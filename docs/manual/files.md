# Files

What you can do here: open the demo songs, save and reopen projects, keep versions and backups, start from templates,
pack a project with its samples, import MIDI and audio, and export the song as audio, stems or
MIDI.

## Projects

A project is one `.loopproj` file (JSON inside). It holds everything except the audio files it
uses, which it refers to by path.

| File menu | Key | What it does |
|---|---|---|
| New | <kbd>Ctrl</kbd>+<kbd>N</kbd> | An empty project with four drum channels |
| New from template ▸ | | An empty project or one of the [starter templates](#templates) |
| Open… | <kbd>Ctrl</kbd>+<kbd>O</kbd> | |
| Recent ▸ | | The ten projects last opened or saved, newest first. One whose file is gone is dimmed: choosing it takes it off the list. **Clear list** empties it |
| Save | <kbd>Ctrl</kbd>+<kbd>S</kbd> | Asks for a place the first time |
| Save as… | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>S</kbd> | |
| Save new version | <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>S</kbd> | Saves beside the project under the next free number: `song.loopproj`, then `song_2.loopproj`; a version that is already there is never replaced |
| Revert to saved | | Throws away the changes since the last save |
| Demo songs ▸ | | One of the four built-in [demo songs](#demo-songs) |
| Save as template… | | Keeps the project as a named template |
| Exit | <kbd>Alt</kbd>+<kbd>F4</kbd> | Asks first if there are unsaved changes or a render is still running |

New, Open, Recent, Revert, the demo songs and the templates replace the open project. So do a
project file dropped on the window (or opened from the [browser](browser.md)) and a backup opened
from File settings. With unsaved changes each of them asks first: **Save** (and then goes ahead,
unless the save was cancelled or failed), **Don't save** or **Cancel**. A save that warns (an installed
plugin whose current settings it could not keep) stops there instead: the project stays open, saved,
with the warning in the hint bar, and choosing the command again goes ahead. This is so whether
Save writes in place or first asks where. A take still being recorded ends before the question and
counts as a change, also a note whose key is still down. Edits in the
[audio editor](audio-editor.md) that are not applied yet count as one too: **Save** applies them, and
nothing is written for them before that.

A name picked in a save dialog gets `.loopproj` unless it already ends in it, in any case. A dot
in the name is part of the name: `My Song v1.2` is saved as `My Song v1.2.loopproj`. The same goes
for a zipped package (`.zip`) and for mixer and channel state. When the name with its extension
added is a file there is already, LoopCraft asks whether to replace it (**Replace** or **Cancel**,
which writes nothing), since the dialog only asked about the name as typed. Saving again to the
open project's own file asks nothing. A folder or name that is not valid UTF-8 cannot be written
to: the save or export writes nothing and says so.

**Options ▸ General settings ▸ Reopen last project** starts LoopCraft on the project you last
opened or saved instead of a new one (off unless you switch it on; a project given on the command
line still wins).

Audio that LoopCraft itself makes for a project (recorded takes, rendered patterns, audio edits)
goes into a `recordings` folder beside the project file. Until the project has been saved once, it
goes into the user data folder instead, so save early.

## Backups and recovery

- **Safe saves.** A save writes the whole new file before it takes the old one's place, so a full
  disk, a lost drive or a crash in the middle of a save leaves the previous file as it was. The
  same goes for packages, channel and mixer states, presets and the preferences.
- **Backups.** Each save keeps the version it replaces, in the backup folder, named with the
  project's name and the time. Once a project has been saved, each recovery copy of a change since
  is kept there too, so an earlier unsaved state can still be opened after later edits.
  **Options ▸ File settings** shows the folder, sets how many are kept for each project (ten unless
  you change it) and lists them, newest first; click one to open it as a new, unsaved project.
  Projects of the same name in different folders each keep their own, and only backups LoopCraft
  made are ever removed: other files in the folder are left alone.
- **Recovery copy.** While a project has unsaved changes, a copy is written to the user data folder
  every fifteen seconds (the interval is in the same window). A save, a clean exit or a new project
  removes it. On macOS, ⌘Q, **Quit** in the Dock and logging out don't ask about unsaved work, so
  they leave the copy there. If it is still there at the next start, LoopCraft offers to recover it. Closing that
  question with Escape keeps the copy, and the next start asks again; **Recover** puts a new copy in its
  place, and **Discard** deletes it.
  Each open window keeps a copy of its own, also when two of them recover the same work.
  Opened with **File ▸ Open…**, a copy is an untitled project: save it under a name of its own.
  The copy itself stays until the question about it is answered.
  When several are left, each start offers the newest. A copy that a newer LoopCraft wrote may not be
  offered, or may stay after **Recover**, so that nothing in it that this version doesn't know is lost.
  An earlier LoopCraft doesn't offer the copies of this one, nor one of its own that this one has
  offered: open this one to recover them. What you change in an installed plugin's
  own editor is asked about and kept too, but the copy has it only once LoopCraft closes, or after the
  next change to the project. A plugin whose editor was opened and that can't give its settings is asked
  about once, and **Save** then says that they are not in the file. The copy kept when macOS quits
  LoopCraft has the last settings the plugin gave. Edits in the audio editor that are not applied yet
  are in the copy only once LoopCraft closes.

## Demo songs

**File ▸ Demo songs** opens one of four songs. Each is built by LoopCraft from its own synthesised
instruments (there is not a sample in them), opens in song mode, and is yours to take apart: they
are the quickest way to see how a feature is used.

| Song | What it is | What to look at |
|---|---|---|
| First Light | 16 bars in A minor at 126 BPM | Step-sequenced drums, a bass, chords, a lead and an arpeggio; an effect chain on every mixer track |
| After Hours | House: 24 bars in C minor at 124 BPM | The Drum Machine; the Bass Line with accents and slide notes, ducked by the kick through a sidechained Compressor; a pad pumping through the Volume Shaper; note echoes on the Stab channel; an automation clip that opens the pad's filter |
| Rainy Window | A swung lo-fi beat: 16 bars in C major at 86 BPM | Swing; the Lo-Fi effect on drums and keys; the String Ensemble; pink noise from Noise & Tone as vinyl hiss; a reverb on a send |
| Tide Pools | Ambient in 6/8: 24 bars in E minor at 100 BPM | A time signature other than 4/4; a channel arpeggiator with a second instrument layered under it; the Wavetable and Additive synths; a Convolution Reverb on a send; two automation clips that are LFOs and one that fades the master |

The three newer songs end in a Maximizer or a Limiter on the master with its ceiling at -1 dB, and
their mixes stay under full scale without it.

From the command line, `loopcraft --demo` opens First Light and `loopcraft --demo tide-pools` (or
`after-hours`, `rainy-window`) one of the others; `loopcraft-cli` takes the same. The command is
`file.openDemo` with a `name`; `file.demos` lists them.

## Templates

**File ▸ New from template** starts a project from a layout. Besides **Empty** there are six
starters:

| Template | What you get |
|---|---|
| Drum machine + bass | A Drum Machine and a Bass Line on their own mixer tracks, with one bar of drums and bass to change |
| Four-track beat | Drums, bass, chords and lead: a channel, a pattern, a playlist track and a mixer track for each, and one bar of drums |
| Synth sketch | A pad, keys, a lead and a bass to play, with sends to a reverb and a delay bus |
| Recording session | Playlist and mixer tracks named for vocals, guitar, keys and a room microphone, with a gate and a compressor where they help, a Tuner on the guitar and a reverb to sing to. **Options ▸ Record audio input** is switched on as it opens (see [Recording](recording.md)) |
| Mixing | Eight named and coloured mixer tracks with a Parametric EQ and a Compressor each, sends to a reverb and a delay bus, and a master chain |
| Empty with master chain | Nothing but a Parametric EQ, a Compressor, a Maximizer and a Loudness Meter on the master |

They start at the tempo of a new project. The ones with a master chain end in a Limiter or a
Maximizer with its ceiling at -1 dB.

**File ▸ Save as template…** asks for a name and keeps the open project as a template of your own,
in a `templates` folder in the user data folder. If you already have a template of that name, it
asks before replacing it. Yours are listed under the starters in **File ▸ New
from template**, in alphabetical order, and open untitled as the starters do (unsaved work is asked
about first). A command opens one with `file.newFromTemplate` and its name (`file.templates` lists
every template); one of yours with the name of a starter is the one that command opens, and
`own: true` opens only one of yours, even one named `basic` or `empty`.

## Packages

**File ▸ Export ▸ Zipped loop package…** writes one `.zip` with the project and every file its
plugins play: samples, SoundFonts, the Slicer's and Granular's loops, Drum Pads kits and
convolution impulse responses. A sample whose file has gone since it was loaded (moved or
deleted) is packed from the audio held in memory, as a WAV file. Any other file that cannot be read
when the package is written is left out, and that includes a SoundFont, even one that still plays:
its `.sf2` is needed. The export still finishes; the hint bar names what it left out on one line,
which a long path or several files can cut short. `file.exportZip` run by a script or an agent
lists every file left out in its answer's `warnings`. **File ▸ Open zipped loop package…** unpacks the samples into a new folder beside the zip (named
after it, ending `_unpacked`) and opens the project unsaved: save it where you want to keep it. **File ▸ Open…** (Ctrl+O) and
dropping a `.zip` on the window open a package the same way. Like opening a project, each asks
first when the open project has unsaved changes, and a zip without a project in it is reported
without closing the open one.
If that folder is already there, from an earlier open or your own, it is left as it is and the
samples go to `_unpacked_2`, then `_unpacked_3` and so on. Two samples whose names differ only
by case (`Kick.wav` and `kick.wav`) are one file name on Windows and macOS, so the second is
unpacked with a number in front (`2_kick.wav`), and each sampler still plays its own. A numbered
name that would pass 255 bytes (fewer characters when they are not plain ASCII) is shortened before its extension. Folders whose names differ only by case are one folder, named as it first comes in the package. A package whose samples are in more than 64 folders does not open. A sample whose full path
would be longer than the system can open (4096 bytes on Linux, 1024 on macOS and FreeBSD) is not unpacked, and
the open fails. On Linux, macOS and FreeBSD, opening a package with samples also needs leave to
list the zip's folder, not only to write in it. If the open
fails after some samples were unpacked, they stay in the new folder, and the message names it:
the open removes nothing, so it cannot remove a file that something else put there meanwhile.
Delete the folder when you no longer want it.

The size limit for opening and exporting a package is 256 MiB, including ZIP headers. Export
stores every entry without compression. If you repack the ZIP, choose **Store** for every entry,
including folders. An export over the size limit leaves any existing destination file intact.

**File ▸ Export ▸ Project data files…** copies the project's samples into a folder without zipping.

## File formats

| Kind | Reads | Writes |
|---|---|---|
| Project | `.loopproj`, zipped packages (`.zip`) | `.loopproj`, zipped packages |
| Audio | WAV, AIFF, FLAC, MP3, Ogg Vorbis, AAC/M4A, ALAC, CAF | WAV (16, 24 bit, 32 bit float), FLAC (16, 24 bit), MP3, Ogg Vorbis (desktop app) |
| Notes | Standard MIDI Files (`.mid`, `.midi`): formats 0, 1 and 2, any ticks per beat, SMPTE time | Standard MIDI Files: format 1, or format 0 for one track; 96 ticks per beat |
| Instruments | SoundFont 2 (`.sf2`) | |
| States | mixer track (`.loopmix`), channel (`.loopchan`) | the same |

## Import

- **File ▸ Import ▸ Audio file…** adds a Sampler channel with the file.
- **File ▸ Import ▸ MIDI file…** asks for the file and opens the import dialog on it. So does a
  MIDI file opened from the [browser](browser.md) or dropped on the window. Nothing is imported
  until **Import** (or <kbd>Enter</kbd>).

![The MIDI import dialog on a file of nine tracks, set to add them to the project in patterns of four bars, played by a SoundFont](images/midi-import-dialog.png)

The line at the top says what the file holds: tracks, notes, length, tempo and time signature. (A
click on a MIDI file in the browser shows the same line in the hint bar, and plays the file through
a preview tone.)

| Option | Choices | Notes |
|---|---|---|
| Import as | New project, Add to project, Into pattern | A new project replaces the open one (it asks first when there is unsaved work) and opens in song mode. Add to project keeps everything and adds channels, patterns and clips. Into pattern adds only notes: to the selected channel, in the selected pattern. The dialog opens on New project when the open project has no notes and no clips |
| Channels | Auto, By track, By channel, Merged | What becomes a channel: each track of the file, each MIDI channel, or all of it as one. Auto goes by track, and by channel for a file that is a single track (format 0) |
| Patterns | One, 4 bars, 8 bars, 16 bars, Markers | One pattern for the whole file; or one every so many bars, where stretches that hold the same notes share a pattern; or one from each marker of the file to the next. Either way the clips are laid out so that the song plays as the file does, on one playlist track picked as for a recorded audio take: the first unlocked track that plays (neither it nor its track group is muted; a soloed track plays even when its group is muted) and has no clips, else the first unlocked track that plays, else the first unlocked track with no clips, else the first unlocked track |
| Tempo | on, off | On takes the file's tempo. A file that changes tempo also gets a tempo automation clip that steps as the file does. A file with no tempo at all leaves a project it is added to at its own tempo; a new project for it is at 120 BPM, as the file plays on its own |
| Quantize | Off, 1/64, 1/32, 1/16, 1/8 | Moves the start of every note to the nearest line of that grid |
| SoundFont | Built-in synths, or an `.sf2` file | Click for the file dialog: every channel then plays the SoundFont's preset for its track's bank and program (drums on the percussion bank) instead of a built-in synth. **Built-in** goes back to the synths. Not for Into pattern, and not in the web app |
| Take | All parts, or one of them | Into pattern only, for a file of more than one import part (tracks or channels, as Channels splits it): click to go round them |
| MIDI channels | 1 to 16, each on or off | Into pattern only: only the notes on the lit MIDI channels of the file are taken, whichever track they are on and whatever Take is set to. All are lit when the dialog opens; with none lit, or none of the taken part's channels, Import brings in nothing and says so |
| Parts | Each import part of the file, on or off | New project and Add to project only: the parts (tracks or channels, as Channels splits it) brought in. All are lit when the dialog opens and again when Channels changes; a part left out makes no channel, notes, clips or automation, and its notes are counted in the report. With none lit, Import is out of reach |

From the browser a MIDI file can also be dragged: onto the **channel rack** or the **playlist** it
is added to the project at once (on the playlist its clips start on the track and at the bar under
the pointer), and the project keeps its tempo; onto the **piano roll** its notes go into the pattern
shown, for the channel shown, the file's start on the snap line at or before the pointer. A file
that splits into more than one import part (by default one part per MIDI channel for a format 0
file, one per track for the other formats), or into one part that plays on more than one MIDI
channel, opens the dialog set to Into pattern and to that place,
to choose one or all. While it is open it keeps to the pattern and the channel it was dropped on,
wherever they are moved in their lists; deleting either of them, an undo or a redo closes the dialog.

What becomes of what is in a MIDI file:

| In the file | In the project |
|---|---|
| A track (or MIDI channel) | A channel named after the track, with an instrument of the General MIDI family its program names: pianos, guitars and plucked sounds on the Pluck, electric pianos, bells and mallets on the FM Synth, organs on the Additive synth, basses on the Bass Line, strings and ensembles on the String Ensemble, brass and synth pads on the Super Saw, reeds, pipes and synth leads on the Triple Osc, synth effects on the Wavetable |
| MIDI channel 10 (drums) | A Drum Machine, each General MIDI percussion key on its nearest piece (kick, snare, hats, clap, toms, rimshot, cowbell, cymbal). Sounds it has nothing like are dropped and counted |
| Notes | Notes, with their velocity and length. Any ticks per beat is brought to LoopCraft's 96: notes that started together still do, notes that touched still touch, and none is left without length. Same-key notes that overlap are told apart oldest first |
| Sustain pedal (controller 64) | The notes held under it are lengthened until it comes up (a key struck again under the pedal ends the note ringing on it). Not for drums |
| Volume (controller 7) and expression (11) | The channel's level is the volume set up to the first note (else the default) times the expression. When either changes later, a "*channel* volume" automation clip of steps follows it. Expression starts fully open and changes only where the file changes it |
| Pan (controller 10) | The channel's pan is the value set up to the first note (else the centre), and later changes become a "*channel* pan" automation clip of steps |
| Modulation (controller 1) | An automation clip of steps on the parameter the wheel plainly moves: the Wavetable's LFO depth or the String Ensemble's vibrato depth. It starts at rest. Other instruments have no target, so it is dropped and counted |
| Tempo changes | The project's tempo (the first) and, when there are more, a tempo automation clip of steps. With none, a new project is at 120 BPM and a project the file is added to keeps its tempo |
| Time signature | The project's, in a new project; added to an existing project, the file does not change the signature it starts in. Each later change becomes a [signature change](playlist.md#tempo-and-time-signature) of the song. One that is not on a bar line counts from the next bar line; one a project cannot keep (more than 32 beats, or a 64th-note beat) is dropped and counted |
| Markers and cue points | Playlist markers |
| Pitch bend | A "*channel* pitch" automation clip of steps, in semitones: the wheel all the way up or down bends by the channel's bend range, which the file sets with registered parameter 0 (controllers 101 and 100 at 0, then data entry, controllers 6 and 38), or two semitones when it sets none. It starts at rest. A channel that merges several MIDI channels follows the bend of the one that plays most of its notes; the others' bends are dropped and counted unless they are the same. Notes for a pattern have no place for it, so there it is dropped and counted. Instruments that take their pitch when a note starts (the Pluck, for one) bend the notes that start during a bend, not the notes already ringing |
| Other controllers, channel pressure, later program changes | Dropped, and counted in the report |
| Lyrics, polyphonic aftertouch, system exclusive data, key signatures | Left out |

A file that is cut short, has wrong lengths in it or garbage after its end gives what could be read
of it, with warnings; one that is no MIDI file at all is an error. The hint bar says what went
wrong, and the command's answer lists every warning and everything dropped. Very large files are
held to bounds: 64 MB, 500,000 notes, 256 channels.

By command (`file.importMidi`, see [Agents](agents.md)) the dialog's SoundFont is `soundfont`, the
path of an `.sf2` file, and its Parts is `parts`, a list of the parts' places in the dialog's list
(from 0; `view.midiImport` answers the list): all of them when it is not given. A place past the
end of the list, or a list that leaves out every part, is refused. A file that cannot be read as a SoundFont is refused: the hint bar says why,
and the dialog stays open.

## Export

**File ▸ Export ▸ WAV file…** (<kbd>Ctrl</kbd>+<kbd>R</kbd>), **FLAC file…**, **MP3 file…**,
**OGG file…**, **MIDI file…** and **All channels as WAV files…** open the export dialog set up for that kind of
file. **Export…** then asks where to save. MIDI files are written immediately. Audio renders in the
background after the dialog closes, so you can go on working and playing (see [Renders in the background](#renders-in-the-background)).
A name that does not already end in the format's extension (`.wav`, `.flac`, `.mp3`, `.ogg`, `.mid`;
`.midi` is kept for MIDI too) gets it, in any case: a WAV export named `Mix v1.2` is written as
`Mix v1.2.wav`, and one named `Mix.mp3` as `Mix.mp3.wav`, since it holds WAV. When that adds an
extension and names a file there is already (the open project's own file included), LoopCraft asks
whether to replace it; **Cancel** writes nothing and leaves the dialog open.

![The export dialog set to a 24 bit WAV of the full song](images/export-dialog.png)

| Option | Choices | Notes |
|---|---|---|
| Format | WAV, FLAC, MP3, OGG, MIDI | WAV and FLAC hold the sound exactly; MP3 and OGG (Ogg Vorbis, desktop app only) are small copies; MIDI holds the notes |
| Range | Full song, Pattern, Loop region | The loop region must be set in the playlist first |
| Files | One file, Mixer tracks, Channels, Playlist tracks | Split exports write numbered files in a folder. Mixer tracks contain each audible insert after its effects, pan and fader, including returns fed by sends. Channels render one channel at a time, with the sound of the channels it plays when it is a Layer: that sound is in the Layer’s file, and a layered channel’s own file holds only its own notes and clips. Playlist tracks (song or loop) render each track’s clips from the start of the range, with automation from every lane |
| Include master | on, off | With Mixer tracks, also write the full mix (normally `00 Master.wav`). Master effects applies to that file alone in this mode |
| Sample rate | 44.1, 48, 88.2, 96 kHz | MP3: 44.1 or 48 kHz |
| Bit depth | 16 bit, 24 bit, 32 bit float | FLAC: 16 or 24. MP3 and OGG show **Bitrate** instead: 128, 160, 192, 256 or 320 kbit/s |
| Channels | Stereo, Mono, Left only, Right only | WAV only. Mono mixes both sides into one channel; Left only and Right only keep one side. A one-channel file is half the size. Applies to each file of a split export, before Normalise and Dither. A split export writes the same files as in stereo, so a track whose sound is all on the other side gets a silent file |
| Dither | on, off | A trace of noise that hides the rounding to 16 bits |
| Tail | Cut at the end, Ring out, Wrap to the start | What happens to sound past the last bar. Wrap mixes it into the start for a seamless loop |
| Longest tail | 1, 2, 4, 8, 16 s | A ringing tail ends at silence, or after this long |
| Normalise | Off, 0, -0.3, -1, -3 dB | Brings the peak to that level |
| Insert effects | on, off | On by default. Turn off to bypass effects on all mixer inserts for this audio export. Master effects and live playback keep their own settings |
| Master effects | on, off | Off bypasses the effects on the master |
| Markers | on, off | WAV of the full song or loop region: write the playlist markers as cue points (see below) |
| As heard | on, off | MIDI only: write what is heard instead of what is written (see [What a MIDI file holds](#what-a-midi-file-holds)) |
| One track | on, off | MIDI only: one track for all channels, a format 0 file |

The line at the bottom gives the length and an estimate of the size. Export uses the same code as
playback, so the file is what you heard.

A WAV file of the full song or the loop region can carry the playlist's markers as cue points,
which audio editors and samplers show as markers: turn on **Markers** in the dialog, or run
`file.export` with `markers: true`. Each marker lands on the frame where playback reaches it, at
the tempo it plays at. In the full song a skip or jump marker is where playback reaches it, the
marker it lands on is on that same frame, and a marker playback passes over, or that lies after a
stop marker, gets no cue; neither does one on the very end of the range, where the file has ended.
The sound is the same as without them, and patterns, other formats and an export without the
option get none.

### What a MIDI file holds

A MIDI export takes the range (full song or pattern), **As heard** and **One track** from the
dialog, and nothing else of it. The song is the playlist as it plays: each pattern clip gives the
notes that start inside it, once, where it lies; muted clips and muted tracks give nothing. An
end marker ends the file's notes as it ends playback: a note held across it stops there.

| In the project | In the file |
|---|---|
| A channel with notes | A track named after it, on a MIDI channel of its own (more than fifteen melodic channels share), with its level and pan (controllers 7 and 10) and a program of the General MIDI family nearest its instrument, so that the file comes back on the same synths |
| Drum Synth, Drum Machine and Drum Pads channels | MIDI channel 10, each drum on its General MIDI percussion key |
| Notes | Notes, with velocity and length |
| Channel volume, pan, modulation and pitch automation | Song only: volume (CC 7), pan (CC 10), modulation (CC 1, for Wavetable LFO depth and String Ensemble vibrato depth) and pitch bend (with RPN 0 bend range when beyond ±2 semitones). Stepped curves keep their exact steps; continuous curves and LFOs are read every 6 ticks (or clip length ÷ 16,384, rounded down, on clips of 114,688 ticks or longer). Stops at the song's end marker. When several exported channels share a MIDI channel (such as drums on channel 10), differing controller or pitch curves are omitted and reported |
| Tempo, and a tempo automation clip | The tempo map: the curve is read every 12 ticks where it bends, and changes under 0.05 BPM are left out |
| Time signature | Exporting a pattern, the project's own. Exporting the song, the one it opens in (the arrangement's own opening signature where it has one, else the project's), then every signature change, each as a Time Signature event on its bar line |
| Playlist markers | Markers (the song only). A signature change is written as a Time Signature event, not as a marker |
| Muted notes, slide notes | Never written, and counted |
| A note's own pan and fine pitch | Dropped, and counted: in a MIDI file pan is a setting of the whole channel |

In the piano roll, choose **Tools → Export score as MIDI…** to save the displayed channel’s notes.
Nested notes of the same pitch use extra MIDI channels as needed to keep their lengths. If the
channels run out, the score uses another track. A drum score keeps the pitches written in the piano
roll on pitched MIDI channels. The hint bar reports omissions, including muted and slide notes.
If no notes can be exported, the file is left untouched.

With `file.exportMidi`, set `what: "channel"` to export one channel of the selected pattern.
It uses the selected channel unless you supply `channel`, and keeps the initial rest.

Two choices of the export dialog are for a MIDI file only. **As heard** (`expand: true` by
command) writes what is heard instead of what is written: arpeggios, note echoes and layered channels played out, swing and the
channel's time shift applied, the channel's transpose, length and velocity settings applied, and
channels that are muted left out. (Cut groups, mono and the polyphony limit end sounds early; they
are not written.) **One track** writes one track for all channels (a format 0 file): by command,
`split: "single"` with `file.exportMidi`, or `one_track: true` with `file.export`.

A song written to a MIDI file and imported as a new project comes back with the same notes
(start, key, length, velocity) on every channel and the same tempo map: the four demo songs are
tested that way.

### Renders in the background

An audio export, a pattern render and a consolidation of clips (see [Playlist](playlist.md#the-clip-menu))
do not hold the window. While one runs, a strip in the lower right corner of the workspace shows it:

| In the strip | What it tells |
|---|---|
| The bar and the line above it | How far the render is, what it is at (**Rendering 42%**, **Encoding MP3**, **Writing**) and how long it has taken |
| **Cancel** | Stops the render. Nothing is written, a file that was there before is as it was, and the project is left alone |
| **… : done** | The render has ended: the folder it wrote to, with **Show in file manager** (not in the web app). It goes away after twenty seconds, or with **Dismiss** |
| **… : done**, with warnings | The export left out installed plugins that did not load. Each is listed in full between the heading and the folder: the channel, or the mixer track and slot, the plugin, what that did to the sound (the channel is silent, or the sound passes through the effect unchanged) and why it did not load. Only a plugin the render would have heard is listed. A long list scrolls, with the mouse wheel or from the keyboard: Tab to it, then the arrow keys, Page Up, Page Down, Home and End. The export's answer has the same list in `warnings` |
| **… failed** | Why, until you dismiss it |

When more notices are up than the workspace has room for (several exports with warnings, a small
window, a large interface scale), the strip scrolls as a whole, with the mouse wheel over it or from
the keyboard: Tab brings each notice into sight in turn, its heading, its warnings and its buttons.

A render works on the project as it was when it started: what you change meanwhile is not in the
file. Several can run at once (eight at most). A file appears under its name only when the whole
export is done (until then it is written beside its place under a name ending `.tmp`), so a stems
folder is never half filled.

New, Open and the other items that replace the project, and Exit, ask first while a render runs:
**Wait** (go ahead when it is done), **Cancel job** (stop it and go ahead) or **Keep working**. A
MIDI import that waits stays in its dialog until then: **Cancel** there drops it, and so does
opening a MIDI file again (the same one or another), which also takes back a question the
import left open. A
pattern render or a consolidation that is still running when its project is closed is stopped: its
audio has nowhere to go. An export has what it needs and carries on.

Two more ways to make audio from the project:

- **Patterns ▸ Quick render as audio clip** and **Render as audio clip**
  (<kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>C</kbd>) render the selected pattern to a WAV and place it in
  the playlist as an audio clip.
- **Patterns ▸ Render and replace** (<kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>R</kbd>) also swaps the
  pattern's clips in the playlist for the audio.

**Render as audio clip** and **Render and replace** ask first: turn **Master effects** off to leave
the master track's effects out of the audio, which plays through them again in the playlist (the
mixer tracks' effects stay in). The master's level, pan and stereo settings are never in the
audio: they apply when the playlist plays it. **Quick render** goes ahead with the last choice. Both
render in the background too: the clip arrives, as one undo step, when the render is done. A pattern
that is edited before then keeps its clips, and the audio is kept in the recordings folder.

The dialog targets the pattern selected when it opens, even if you move it or select another.
Opening a project closes the dialog. Automation can set the same switch with
`pattern.setRenderMasterFx` and a boolean `master_fx` before calling `pattern.quickRender`.

**Tools ▸ Purge unused audio clips** removes sampler channels that were made for audio clips and no
longer have any. A channel that has notes, or is layered under one that does, stays.

## Known limits

- The demo songs and the starter templates were checked by rendering them and measuring the result
  (length, level, a hit on every downbeat, every note in key and on the grid), not by ear.
- A render that is cancelled while it encodes or writes a file stops when that file is done, not in
  the middle of it. Closing LoopCraft waits that long.
- The strip of background renders was looked at in the headless harness, where a frame is the clock;
  renders on a worker thread are covered by tests, not watched in a window.
- A MIDI export uses only the range (full song or pattern) and its own two choices; the audio
  options do not apply to it.
- MIDI import and export were tested on files LoopCraft's tests build by hand and on its own
  exports, not on files from other programs. Other channel and effect automation curves are not
  written to MIDI files.
- Controllers belong to a MIDI channel. When importing by track, only selected tracks and
  controller-only tracks contribute controller changes and pitch bends. Every project channel
  playing that MIDI channel follows those changes. Settings at or before the MIDI channel's
  first included note set the starting values. Each project channel uses its track's own
  settings and takes the MIDI channel's values for any its track leaves unset. Later changes
  on a contributing track move every channel that plays the MIDI channel. When every such track
  sets a controller itself, other tracks' settings of it are counted as dropped. (In a format 2 file each track is a
  sequence of its own, so a track's controllers only go to its own notes.) A channel made of several MIDI
  channels (one track of several, or Merged) follows the controllers of the one that plays most of
  its notes, even when that one has none; the others' are counted as dropped.
- **Into pattern** brings in notes only: every volume, pan, expression and modulation change of the
  part, its first settings included, is counted as dropped, once however many parts it goes to.
- A controller curve goes on a playlist track that is neither locked nor muted (automation on a
  muted track does not play) and has no other clip where the curve's clip goes, so every curve
  can be seen and picked on its own. When there is no such track, one is added at the end; only
  with the playlist full is the curve dropped and counted. Its clip is as long
  as the imported patterns' clips, and runs on past them only to the bar of a change that comes
  after them.
- A change that leaves the level where it was makes no point: a controller sent again at the value
  it already has, or the expression moving while the volume is down. When a
  curve still changes more often than a clip holds, every so many changes are kept, and the last,
  and a warning says so.
- When a merged channel holds more notes than one import brings in, the MIDI channel whose
  controllers it follows is chosen by the notes that were brought in.
- After an import that left something of the file out or has warnings, the hint bar says so (each
  count of what was dropped, then the warnings) until the next command; the command's answer has
  the same.
- A MIDI file dropped on the window from the file manager opens the dialog wherever it is dropped;
  only a drag out of the browser lands on the panel under the pointer.
- A tempo that ramps is written to a MIDI file as small steps, and comes back as steps.
- A project refers to samples by path: move the files and the Sampler shows "not found — click to
  replace".
- The file pickers were not exercised for this manual: saving, opening, importing and exporting
  were run with paths given directly.
- The list of recent projects is kept by the desktop app only: a headless run (the CLI, the MCP
  server) leaves it alone.
