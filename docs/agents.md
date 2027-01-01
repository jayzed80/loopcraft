# LoopCraft for agents

Everything in LoopCraft is a command, and every control on screen has an automation id. There are
three ways in; they share one command set.

Command parameters that use the shared flag parser accept JSON booleans (`true` and `false`),
numbers (`1` and `0`, respectively), and the lowercase strings `"true"` and `"false"`.
Omitting a flag selects its command-specific default. Any other supplied value returns `BadParam`.

## MCP

```bash
loopcraft-cli mcp --automation-read-root . --automation-write-root . --demo
```

serves the Model Context Protocol on stdio with a headless session. Tools: `execute` (run a command),
`commands` (list them with parameters), `inspect` (the whole state as JSON), `run_script` (a
[script](#scripts) of many commands, in one call).

Both root options are required. Give the server the smallest input and output folders it needs.
Use an explicit path to save. Run scripts in the headless session so that each command can be
checked against the same grants. The bridge cannot enforce those checks inside an app script.
Commands also read and write files that you did not name: the samples of a project, or edited audio
in `recordings/` beside it. These are held to the roots like the files you name:

- What a project you open names outside the read roots, installed plugins too, is not loaded, nor
  packed or copied by an export, and the answer says so. Other commands that would bring such a file
  in are refused. Edits, renders and takes that were put in a write root can be used while they are
  loaded, and are exported as they were loaded.
- An installed plugin outside the read roots that the user's project already plays goes on playing.
  What would load it again is refused: a copy of it, a render, an undo that brings it back, a script
  that takes it out, another output or input device, buffer size or sample rate. A plugin that is a
  folder also needs the file inside it that is loaded in the read roots.
- Only the user can add or remove folders to look for installed plugins in, or start the search
  (`plugin.rescan`).
- A listing or search of files leaves out what is outside the read roots, also behind a link.
- The file manager opens only on a file or folder whose containing folder is in the read roots, since
  its window lists that folder. It is asked for by clicks and keys alone.
- Save the project inside a write root before a command that writes beside it.
- Presets, templates and scripts in the user data folder are listed and read only if the folder they
  are in is in the read roots (each plugin's presets have a folder of their own). They are saved
  by clicks and keys alone, and changed only in a write root.
- Recovery copies are left for the user to open, recover or discard. Nothing is written over one,
  whatever the roots.
- LoopCraft's own preferences, browser library and backups are still written, but only the user can
  change `backup_folder`, `backups_keep`, `recent_projects` and `reopen_last`, also by `options.reset`.
  What an agent opens or saves does not go on the list of recent projects. A save over a file
  outside the read roots keeps no backup if the backup folder is in a read or write root, and the
  answer says so.

Over the bridge the app does these checks, for clicks, keys and screenshots as well; an app too old
to do so refuses the request. While clicks and keys play, the same holds for what the user does. What waits
for a file chooser, a question, a render or a take keeps the roots it was asked for under, and so does
a search in the browser. What an agent holds down is let go under its roots, also when its connection
ends, input with other roots comes or the user clicks. A file chooser is the user's to answer, and opens
where they last chose a file. A question that one agent's command raised can be answered by the user, but
not by an agent with other roots.

After an agent has clicked, typed or changed what is on screen, the menus and windows list presets,
templates, scripts and backups in its read roots alone, until the user clicks, types or scrolls. An
open menu keeps the list it opened with. What is on screen can be seen, and so can the installed
plugins the app has found, the names in LoopCraft's preferences, and the browser's folders, favourites
and tags. The project the user has open can be played and edited, and rendered if its installed
plugins are in the read roots.

To drive the real window, start the app with a control port and bridge to it:

```bash
loopcraft --demo --control 9878 --control-token-file token.txt
```

```bash
loopcraft-cli mcp --automation-read-root . --automation-write-root . --bridge 9878 --control-token-file token.txt
```

Every connection signs in with the control token. Without `--control-token-file` (or
`--control-token`, or `LOOPCRAFT_CONTROL_TOKEN` / `LOOPCRAFT_CONTROL_TOKEN_FILE`) the app generates
one and prints it to stderr; the bridge needs the same token.

The app closes a connection that has been quiet for 30 seconds, and the bridge opens a new one at the
next call. So you can also close the app and start it again under a running bridge, with the same port
and token. Until then calls fail and say how to start it. A call cut off by a lost connection is not
sent again, as the app may have carried it out: check with `inspect`, which after a restart also shows
what is open now.

The bridge adds the UI tools: `ui_widgets`, `ui_click`, `ui_drag`, `ui_scroll`, `ui_key`, `ui_text`
and `ui_screenshot`. (`ui_widgets` marks a painted control that shows nothing in the hint bar with
`"hint": false`.) The repository's `.mcp.json` registers both servers for Claude Code.

A first session usually goes: `commands` → a few `execute` calls → `inspect` to check →
`execute file.export` to hear it.

## Command line

`loopcraft-cli` follows [RFC-0018](https://github.com/storytold/craft-contrib/blob/main/rfcs/0018-cli-conventions.md)
(command-line conventions), and `loopcraft-cli --help` and `<subcommand> --help` are the reference for every flag; this page
shows what they are for. Exit status: 0 success, 1 a command failed, 2 a usage error (an unknown or repeated flag, a bad
value, flags that conflict or that the mode doesn't use, all checked before any file is touched), and 128 plus the signal
number when a signal ends the process. Errors are `error: <message>` on stderr. `--version`/`-V` work on every subcommand.
`--json` is on `commands`, the one text listing a program would read. The CLI reads no environment variables. A `run --save`
or `convert` that would replace the file it read needs `--in-place`; `render` never replaces its project.

The Linux packages (deb, rpm and tar.gz) and the FreeBSD package install `loopcraft-cli`'s man pages and its bash,
zsh and fish completions. The macOS and Windows downloads do not carry them (RFC-0018 leaves those platforms out of scope).
The ast-grep scan of RFC-0018 section 3 is not switched on yet.

```bash
loopcraft-cli run -c 'channel.step {"channel": 0, "step": 0}' -c 'transport.tempo {"bpm": 140}' --save beat
```

`--script file.loopscript` runs a [script](#scripts); each `-c` line and each `--script` file runs
as a script of its own, in order, and prints a JSON line per line it ran: `{"line", "command",
"result"}`.

```bash
loopcraft-cli commands tempo --json           # the commands whose id or label holds "tempo"
loopcraft-cli describe transport.tempo        # one command, with a JSON line to fill in
loopcraft-cli script song.jsonl --bounce song.wav --save song.loopproj
loopcraft-cli score --from-tempo intro.tempo.json --emit intro.jsonl --bounce intro.wav
```

`script` runs a `.loopscript` or a [JSON-lines script](manual/scripts.md#json-lines-scripts) on
a new project (or `--project`) and can bounce it (48 kHz unless `--rate`; the selected pattern when
there is no arrangement) and save it under another path. `score`
builds a JSON-lines score whose sections land on a cue sheet's bars; `--emit` keeps the script to
edit and run again. Both check every option before anything runs and refuse an output path that
is an input or another output.

```bash
loopcraft-cli render beat.loopproj -o beat.wav
loopcraft-cli render beat.loopproj -o loop.flac --pattern --bits 16 --tail wrap --normalize -1
loopcraft-cli render beat.loopproj -o beat.mp3 --kbps 320
loopcraft-cli render beat.loopproj --stems stems/ --rate 48000
```

`render` picks its format by the extension of `-o`: `.flac` a FLAC file, `.mp3` an MP3 file, and
anything else (`.ogg` and `.mid` too) a WAV file; stems are WAV files. An Ogg Vorbis or MIDI file
comes from its export command (`file.exportOgg`, `file.exportMidi`), from a script or an agent.
The export commands (`file.export`, `file.exportFlac`, `file.exportMp3`, `file.exportOgg`,
`file.exportStems`) share one set of parameters (`render`'s flags set some of them): `format` (wav, flac, mp3,
ogg, midi; without it `file.export` goes by the extension of `path`, `.mid` and `.midi` included, and writes a WAV
file for any other and for a split export), `mode` (song, pattern, or loop for the loop region), `sample_rate`, `bits`, `bitrate` (of an
MP3 file, in kbit/s: 128, 160, 192, 256, 320; at 32000, 44100 or 48000 Hz; of an Ogg Vorbis file, about 64 to 500, desktop only), `dither`, `tail_mode` (cut, leave,
wrap) and `tail` seconds, `normalize` (peak in dBFS), `channels` (of a WAV file: stereo, mono for both sides mixed, left or right for one side), `split` (single, tracks, channels, or lanes for a file per playlist track;
`path` is a folder for split exports), `master_fx` and `insert_fx` (false
leaves out the master's or every other insert's effects). Mixer tracks contain each audible insert's own output, including
returns fed by sends. Set `include_master` to false to omit the full mix. A MIDI file takes `expand` (true writes
what is heard) and `one_track` (true writes one track for all channels). A WAV file of the song or loop region takes `markers`
(true writes the playlist markers in the range as cue points). In the app, File ▸ Export opens a dialog over the same options
(`view.export` in `inspect`; its controls are `export.*`).

### Templates

`file.saveAsTemplate {"name", "replace"?}` keeps the project as a template of the user's. A name
whose file one of the user's templates already has (names are cleaned to a file name, and compared
whatever their case) is refused unless `"replace": true` is given; the result says whether it
`replaced` one. File ▸ Save as template… asks before it replaces one. A template file that is a
link is never saved through: that save is refused. `file.templates`
lists the built-in names, then the user's templates by file name.

`file.newFromTemplate {"template"}` looks for the name in this order: `basic` and `empty` are
always the built-in ones; then a template of the user's by that name (cleaned as saving cleans it);
then a starter by its id or title. So a template of the user's saved as `Mixing` opens in place of
the Mixing starter, where an agent may read it. With `"own": true` it opens only the user's template whose file is named
exactly that, as `file.templates` lists it, even one called `basic` or `empty`: that is what the
File menu runs for one of them.

### MIDI files

```sh
loopcraft-cli convert song.mid song.loopproj --patterns perBars:4
loopcraft-cli convert song.mid song.loopproj --split byChannel --no-tempo --quantize 24 --soundfont gm.sf2
loopcraft-cli convert song.loopproj song.mid --expand
loopcraft-cli convert song.loopproj drums.mid --what pattern --split single
```

`convert` prints what the import and the export answered, and their warnings on stderr. The flags
are the parameters of the two commands:

| Command | Parameters |
|---|---|
| `file.importMidi` | `path`; `mode`: `appendChannels` (when omitted), `newProject` (replaces the project, in song mode) or `intoPattern` (notes for `channel?` in `pattern?`, of one `part?` of the file or all, and only the notes on the MIDI channels listed in `channels?`, 1 to 16, all when omitted); `split`: `byTrack`, `byChannel` or `single` (by track unless the file is format 0); `patterns`: `one`, `perBars(N)` (or `perBars` with `bars`) or `byMarkers`; `tempo` (false keeps the project's tempo); `quantize` (a grid in ticks); `soundfont` (an `.sf2`: every channel plays its preset of the file's program); `tick` and `track` (where its clips start). Answers `channels`, `patterns`, `clips`, `notes`, `sustained`, `bpm`, `tempo_changes`, `signature`, `markers`, `dropped` (what the project has no place for, by kind, with counts) and `warnings` |
| `file.exportMidi` | `path`; `what` (`song`, `pattern`, or `channel`: the piano roll's score, one channel of the selected pattern; `mode` says the same); `channel` (for `channel`: the selected one when omitted); `split`: `byChannel` (a track each, when omitted) or `single`; `expand` (true writes what is heard: arpeggios, echoes, layers, swing). Answers `tracks`, `notes`, `tempo_changes`, `dropped`, `warnings` |
| `file.midiInfo` | `path`. Answers `summary` (one line), `format`, `tracks` (name, notes, channels), `notes`, `seconds`, `bpm`, `tempo_changes`, `signature`, `markers`, `warnings`. Changes nothing |
| `view.midiImport` | The import dialog: `path` and any option of `file.importMidi` opens it on them (`view.midi_import` in `inspect`; its controls are `midiImport.*`, with `midiImport.go` and `midiImport.cancel`); `open: false` closes it; `choose: true` imports at once a file that holds a single part (into a pattern, of a single MIDI channel) |

What an import keeps and drops, and what a file holds of a project, is in the manual:
[Files](manual/files.md#import).

### Renders in the background

A rendering command (`file.export` and its siblings, `pattern.quickRender`, `pattern.render`,
`pattern.renderAndReplace`, `playlist.consolidate`) renders before it answers: the file is there,
or the clip placed, when the result comes back. With `"background": true` it answers at once with
`{"job": <id>, "label": …}` and the render goes on by itself, on a copy of the project as it was;
this is what the app's own Export dialog and bounce items use for audio. With `"format": "midi"`,
`file.export` writes synchronously and rejects an enabled `background` flag with `BadParam`.
The dedicated `file.exportMidi` command ignores `background` and writes synchronously.

| | |
|---|---|
| `inspect` → `jobs` | The running jobs: `id`, `label`, `progress` (0 to 1, never back), `stage` (`Rendering`, `Encoding MP3`, `Writing`), `cancellable` |
| `job.list` | `jobs` as above, and `finished`: the last sixteen that ended, each with `id`, `label` and `result`: `{"Ok": <what the command answers>}` or `{"Err": "<why>"}` |
| `job.cancel {"id"}` | Stops a job (every job when `id` is left out). Nothing is written and the project is left alone; a cancelled job is not listed under `finished` |

A job writes each file beside its place under a name ending `.tmp` and renames them all at the end,
so a cancelled or failed job leaves nothing, and a file that was there stays whole until then. The
files are the same to the byte as those the command writes without `background`. A bounce places
its audio when the render is done, as one undo step under the command's label; were the clips of a
`playlist.consolidate` changed meanwhile, the result has `"replaced": 0` and a `warning`, and the
audio is kept. At most eight jobs run at once. Opening another project stops the bounces that were
still rendering for the old one.

`playlist.consolidate` takes `clips` (indexes), or `track` with `start` and `end` in ticks (the
track's clips in that time), `effects` (false leaves the mixer tracks' effects and levels out of the
audio and routes it to the track the clips shared), `tail` (seconds rendered on past the last clip
while something rings, 0 to 60; the clip is as much longer) and `sample_rate`; it answers `path`,
`channel`, `clip`, `track` and `replaced`.

`playlist.freezeTrack` takes `track` and, like a consolidate, `tail`, `sample_rate` and
`background`: the track's unmuted pattern and audio clips are rendered through their channels and
mixer effects to one audio clip, and stay in the project muted, with `frozen` set to the id of the
channel that plays the audio (the audio's own clip has it too). It answers `path`, `channel`,
`clip`, `track` and `frozen` (how many clips). `playlist.unfreezeTrack {track}` unmutes them and
removes the audio's clip and channel; it does not need the undo history.

### Audio clips

An audio clip's own fields are part of the clip in `engine.inspect` (`project.clips[n]`): `gain`,
`fade_in`, `fade_out`, `curve_in`, `curve_out` (`linear`, `equalPower`, `sCurve`), `reversed`,
`stretch`, `transpose`, `fine` and `frozen`.

| Command | Parameters |
|---|---|
| `playlist.clipProps` | `clip`, and any of `gain` (dB), `fade_in`, `fade_out` (ticks), `fade_out_past` (ticks past the clip's end the fade out reaches silence; a new `fade_out` alone sets it to 0; given, `fade_out` may begin before the clip), `curve_in`, `curve_out`, `reversed`, `transpose` (semitones, ±24), `fine` (cents, ±100), `keep_length` (repitch at the clip's length even at a stretch of 1), `resample` (link pitch and speed when stretched), `anchor_end` (stretch from the left edge, keeping `start + len` fixed and clamping at tick 0), and one of `stretch` (0.25 to 4), `len` (ticks to stretch the clip to) or `bars`. A new stretch scales the clip's `len`, `offset` and fades; the answer has the `audio` fields, `len`, and `start` |
| `playlist.crossfade` | `clips` (those of them that overlap or meet) or `clip` (with its neighbours), `curve?` (`equalPower`), `len?` (ticks two clips that only meet are made to overlap by; 24). Answers `crossfades`: `[{from, to, len}]`. An error when nothing can be crossed |
| `playlist.split` | `clips`, `tick?` (the playhead). Cuts those the tick lies inside; answers `clips`, the new parts last |
| `playlist.quantizeClips` | `clips`, `zoom?`. Moves each listed clip's start to the nearest line of the playlist's snap (`playlist.snap`, else the toolbar's); Line's grid follows `zoom` (the playlist's points a tick), else it is beats. Omitted group members stay in place. Preserves lengths, offsets and tracks. Returns the number moved in `quantized` |
| `playlist.chop` | `clip`, `sensitivity?` (0 to 1; 0.5). Answers `clips`: the clip and the parts after it |
| `playlist.chopMarkers` | `clip`. Cuts a forward audio clip where the markers of its sample (a WAV file's cue points) play, as playback reaches them (the clip's offset, stretch and pitch, the sampler's pitch, tempo and loop, the song's tempo); each part's offset has it play on from its marker, and what plays before the first marker stays the first part. Refused when the sampler plays backwards or no marker plays inside the clip. Answers `clips` as `playlist.chop` does |
| `playlist.stripSilence` | `clip`, `threshold?` (dB; -48), `min?` (milliseconds; 100). Answers `clips` and `removed` (0 when nothing was silent: no undo step) |
| `playlist.setClip` | `start` moves the clip, then `len` moves its end: a reversed clip still plays what it did from its start, and grows no further than its sample. With `offset` or `untrimmed` too, a reversed clip takes any `len` as it is. `offset` slides what a clip plays under it (slip editing). `untrimmed` (`{lead, len}` in ticks, or null) is the whole backwards play that a trimmed reversed clip is a part of, begun `lead` ticks before it |
| `playlist.stretchMode` | `open?` (toggles when omitted): dragging either edge of an audio clip stretches it instead of trimming (`view.arrange.stretch_mode`) |

A stretched clip plays a copy made on a worker (an offline render — an export, a bounce — always has
it; live playback uses it once it is ready), except when `resample` is enabled with no separate
`transpose` or `fine`, in which case the renderer changes the playback rate directly without a
worker copy.

### Audio editor

The editor (`view.audio_editor` in `engine.inspect`) is open on a sampler's sample or a Drum Pads
pad's. Its edits form a chain of their own: `audio.op` adds one, nothing is written, and
`view.audio_editor.edits` and `.undone` list the chain. `audio.commit`, or `audio.edit {open:
false}`, or opening it on another sample, or **Save** in the question about unsaved work, writes the chain under the gain envelope as one new
`<name> edit <n>.wav` and points the channel at it: one project undo step. Frames are those of the
audio as the chain has left it.

| Command | Parameters |
|---|---|
| `audio.op` | `op` and what it takes (below), `from?`, `to?` (frames; the editor's selection, else the whole sample), `cursor?` (where `paste`, `pasteMix` and `insertSilence` go with nothing selected). Answers `frames` and `edits` (the chain's length), or `copied` for a copy, or `job` for an effect in the background. An edit asked of another sample while the editor has edits is refused |
| `audio.undo`, `audio.redo`, `audio.revert` | The editor's own undo and redo; revert drops the chain and the envelope |
| `audio.commit` | Answers `path` and `frames`; `path: null` with nothing to apply |
| `audio.apply` | One `op` made and applied at once: the old one-step edit (with the editor's chain, when it is open on that sample) |
| `audio.select` | `from?`, `to?`, `cursor?`, `snap?` (the edges to zero crossings) |
| `audio.preview` | `from?`, `to?`, `stop?`: plays the audio as it would be written |
| `audio.envelope` | `points`: `[[frame, dB], …]` (−60 to 12); empty clears it |
| `audio.marker` | `at?` (the cursor) adds one, `remove` (index), `clear` |
| `audio.markersToPads` | A new Drum Pads channel, a pad for each stretch between the markers (16 at most), on the sample with the edits applied |
| `audio.markersToSlicer` | A new Slicer channel in Markers mode on a new file of the sample as heard (edits and envelope; they stay in the editor) holding the markers as cue points (67 inside the sample at most: a slice per key); answers `channel`, `slices` and `path` |
| `audio.toPlaylist` | `from?`, `to?` (the selection, else the whole sample), `tick?` (the song position), `track?` (the first unlocked track that plays (neither it nor its track group muted; a soloed track plays even when its group is muted) with no clips, else the first unlocked one that plays, else the first unlocked one with no clips, else the first unlocked one): the audio as heard (edits and envelope; they stay in the editor) written as `<name> clip <n>.wav` and placed as `record.import` places a take, a new sampler channel and an audio clip as long as the audio, one undo step; answers what `record.import` does, with `from`, `to` and `frames` |
| `audio.measure` | `from?`, `to?`: `peak` and `rms` (dBFS), `lufs` (integrated, BS.1770; `null` for silence) |
| `audio.tempo` | `from?`, `to?`, `set?` (the sampler's stretch tempo). Answers `bpm`; an error with no steady beat |
| `audio.batch` | `folder`, `out?` (`"<folder> processed"`; never the folder itself), `ops?` (`["mono", {"op": "normalize", "db": -1}, …]`; the dialog's when omitted: `view.audio_editor.batch`), `background?`. Every audio file of the folder (not its subfolders) is read, edited and written as a WAV under a free name; answers `files`, `skipped` (with why) and `count`. Cancelled, it takes back what it wrote |

The ops: `trim`, `delete`, `silence`, `insertSilence` (`secs`, 1), `reverse`, `fadeIn`, `fadeOut`
(`curve`: `linear`, `equalPower`, `sCurve`, `fast`, `slow`), `normalize` (`db`, the peak, 0),
`loudness` (`lufs`, −14; the peak held to full scale), `gain` (`db`), `removeDc`, `gate` (`db`, the
threshold, −50), `trimSilence` (`db`, −60; the whole sample's ends), `crossfadeLoop` (`fade`),
`repair` (cubic across at most 4096 frames), `stretch` (`ratio`, 1/16 to 16; `quality`: `tonal`,
`rhythmic`), `pitch` (`semitones`, ±24, the length kept), `resample` (`rate`, 8000 to 192000),
`mono`, `cut`, `copy`, `paste` (in place of the selection, or in at the cursor), `pasteMix` (mixed
in from the cursor; the clipboard is made like the sample: rate and channels), `draw` (`from`,
`values`: samples −1 to 1, `lane?`: one channel), and `effect`: `insert` and `slot` (a mixer slot's
effect as set) or `kind` (an effect's plugin id) with `preset?`, `tail?` (seconds rung on over what
follows, up to 30), `background?` (a job that places the result when it is done, refused if the
sample was edited meanwhile).

Its controls: `audioedit.wave`, `audioedit.ruler` (click: the cursor; drag: scrub; right-click a
marker: remove it), `audioedit.play`, `.stop`, `.zoomIn`, `.zoomOut`, `.fit`, `.undo`, `.redo`,
`.spectrogram`, `.summed`, `.bars`, `.snap`, `.envelope`, `.pencil`, `.marker`, `.apply`, `.revert`,
`.setTempo` (after a tempo was found on a sampler), `audioedit.op.<op>` (the keys, and
`audioedit.op.tempo`, `audioedit.op.pads`), the settings `audioedit.curve`, `.peak`, `.lufs`,
`.gain`, `.threshold`, `.silence`, `.ratio`, `.semitones`, `.quality`, `.rate`, `.effect`,
`.preset`, `.tail`, and `audioedit.info` (what is open and the selection's level). The batch
dialog, from a folder's `Process…` in the browser: `audiobatch.trim`, `.mono`, `.normalize`,
`audiobatch.rate`, `audiobatch.out`, `audiobatch.go`, `audiobatch.cancel`.

Jobs move on a worker thread in the desktop app and the headless MCP server. Where there are no
threads (the web) and in the snapshot harness they move with the frames: a third of a second of
sound a frame, and as much as `harness.advance` is given on top. In the app the render strip lists
them: `jobs.<id>` and `jobs.<id>.cancel` while one runs, then `jobs.done.<id>`,
`jobs.done.<id>.reveal` (Show in file manager: it opens a window on the user's desktop) and
`jobs.done.<id>.dismiss`. The question asked when a project is closed under a render has
`confirm.wait`, `confirm.canceljob` and `confirm.keepworking`.

`loopcraft-cli --help` lists every subcommand: `commands`, `describe`, `script`, `score`,
`info`, `run`, `render`, `convert`, `mcp`, `control`.
With no arguments it prints that help on stderr and exits 2.

### Time signature and tempo along the song

The project's own signature (`project.beats_per_bar`, `project.beat_unit`; `pattern.timeSignature`)
governs pattern timing and provides the default opening meter. A selection starting at tick 0 can give just that arrangement
its own opening signature. Its marker stays at tick 0 when edited. A marker of the kind
`signature` (`project.markers[n]`: `tick`, `name`, `kind`, `numerator`, `denominator`) puts
another in force from its tick on, which is always a bar line of the signature before it.

| Command | Parameters |
|---|---|
| `marker.signature` | `tick?` or `bar?` (1 = the first, as the ruler counts; the playhead when both are omitted), `numerator` (1 to 32), `denominator?` (1, 2, 4, 8, 16 or 32; the one in force there), or `name` (`"7/8"`). It goes to the nearest bar line and replaces a change already there. Answers `marker` (null at the start of the song, where it sets the project's own signature instead), `tick`, `bar`, `numerator`, `denominator` |
| `playlist.timeSignature` | `start?`, `end?` (ticks, default to the Playlist time selection), and a signature as for `marker.signature`. Applies it from the nearest bar line for at least one bar, rounding the end to the nearest bar line of the new meter. The preceding meter resumes there (the opening meter for a range starting at zero), unless a signature marker already occupies the end. Returns `start`, `end`, `numerator`, `denominator`. Both boundaries form one undo step |
| `marker.set` | `marker`, and for a signature marker `tick?` (the nearest bar line), `numerator?`, `denominator?` or `name?` (`"3/4"`); `kind: "signature"` makes any marker one. Answers `marker`: its place among the markers now |
| `marker.remove` | `marker` |
| `playlist.tempoChange` | `tick?` (the playhead), `bpm?` (the tempo there). A point on the tempo automation clip that lies there; with none in the playlist, one is made over the whole song. Answers `automation`, `index`, `tick`, `bpm` |
| `playlist.editTempo` | Opens the automation editor on the tempo clip, making one first when there is none |
| `playlist.tempoLane` | `open?`. The lane under the playlist's ruler (`view.arrange.tempo_lane`) |

After individual signature edits or a change to the project's signature, later signature markers
keep their tick if it is still a bar line or move to the next one. A selection edit replaces signature
changes within its applied range and refuses the edit if rounding or settling would move, replace
or remove a signature marker outside the selected ticks. The lane's controls
are `playlist.tempoLane` (the key in the tool strip), `playlist.tempo` (right-click:
`playlist.tempo.menu.signature`, `playlist.tempo.menu.selection` for the selected range, `.tempo`, `.edit`), `playlist.tempo.signature.marker.18446744073709551615`
(the project's own, fixed at the start of the song) and `playlist.tempo.signature.marker.<marker>` (drag it
along the lane to move it by bars, double-click it to type a signature, right-click:
`playlist.tempo.signature.menu.edit`, `.delete`).

### Performance mode

`perform` in `engine.inspect`: `on`, `quantize`, `queue` (whether launches queue), `modes` (clip index to launch mode; loop when not
listed), `take` (the song tick a take being recorded began at), `home` (where the performance began:
the first bar line after the song), `midi` (the MIDI channel 0 to 15 whose notes launch the pads),
and `lanes`: each track that plays or waits, `{track, playing: {clip, from, mode}, queued: {clip, at},
later: [{clip, at}, …]}` (`queued` is what it waits for next, `later` the launches queued after it in
their order; `clip: null` queued is a stop). The grid's slots are the playlist's pattern and audio clips: a row
per track that holds one, a column per tick one starts at. Every launch, stop and scene answers `at`,
the song tick it takes effect at.

| Command | Parameters |
|---|---|
| `perform.toggle` | `on?`. On: song mode, the transport at `home`. Off: a take ends, every track and the transport stop |
| `tools.performanceMode` | Every clip loops, every clip start goes to the nearest bar line (an undo step, answers `snapped`), performance mode on |
| `perform.launch` | `clip`, or `track` and `slot` (a column). `release: true` is its pad let go: a gate clip stops at once (answers `stopped`), what was queued after it still starts. Starts the transport when it stands. With `perform.queue` on, a clip launched on a track that waits for clips queues after them for the next line; a track that already waits for 8 launches fails |
| `perform.stop` | `track?` (every track when omitted). Calls off everything the track waited for; a track that only waited is called off |
| `perform.scene` | `slot`: every clip of that column, together at one line, in place of what the tracks waited for. Answers `clips` |
| `perform.quantize` | `value`: `none`, `beat`, `bar` (default), `2bars` or `4bars` |
| `perform.queue` | `on?` (toggles when omitted). Launches on one track queue in their order instead of replacing what waits (off by default; unquantised launches never queue) |
| `perform.mode` | `clip`, `mode`: `trigger`, `gate`, `retrigger` or `loop` |
| `perform.record` | `on?`. Off writes the take into the playlist (one undo step) and answers `written`: the clips this call wrote. A command that switches arrangement during a take writes what was played so far into the arrangement left, in its own step, so `written` counts only what was played since the last switch |
| `perform.midi` | `channel`: 1 to 16, 0 for none. Notes on it launch pads: 36 and up, eight to a track |

The window's controls are `perform.<track>.slot<n>` (a pad; right-click: `….menu.loop`, `.trigger`,
`.gate`, `.retrigger`), `perform.<track>.stop`, `perform.scene<n>`, `perform.stopAll`,
`perform.quantize`, `perform.queue`, `perform.record` and `perform.midi`; `ui.widgets` gives each pad's state as its
`value` (`stopped`, `queued`, `playing`). Without an audio device nothing moves until
`harness.advance`.

## Scripts

A script (`.loopscript`, UTF-8) is the command language written down: a line is
`command.id {json params}` (no parameters is `{}`), `#` starts a comment, and blank lines are
skipped. On top of that, and nothing more:

| Line | |
|---|---|
| `$name = <json>` | Sets a variable. `$result` (what the last command answered) and `$i` are the script's own |
| `${name}`, `${name/json/pointer}` | Its JSON in the line, or within a JSON string its text; a [JSON pointer](https://www.rfc-editor.org/rfc/rfc6901) reaches into it (`${result/clip}`). References nest: `${steps/${i}}` |
| `repeat N {` … `}` | N turns (a whole number, or a list: a turn per item); `${i}` counts from 0 |
| `stop if $name/pointer == <json>` | Ends the script when they are equal (numbers by value; a pointer to nothing is `null`) |
| `# undo: each` | Keeps each edit as its own undo step. The same applies when the script opens a project, saves it under another name, or moves through history with `edit.undo`, `edit.redo` or `edit.step` |

The script is read whole first, so an unknown command id or a broken repeat runs nothing. A
command that fails stops it, and the project and its undo history go back to what they were. Errors
start `line N:`. Bounds: 10,000 lines or 1 MB, 100,000 lines and turns run (the scripts it runs
included), repeats and references 8 deep, scripts running scripts 4 deep.

| Command | Parameters |
|---|---|
| `script.run` | `text`, `path` or `name` (one of the user's, in `<data>/scripts/`), `typed?` (as the prompt of View ▸ Script output runs it: kept in its history, its variables kept for the next line). Answers `log` (`[{line, text, result: {"Ok": …}}]`, the line as it ran), `commands`, `stopped`, `result` (the last answer) |
| `script.check` | `text`, `path` or `name`. Runs nothing; answers `ok`, `errors` (unknown ids, JSON that does not parse, variables used before they are set) and `warnings` (a parameter the command does not list) |
| `script.record`, `script.stop` | Every command that runs in between (not those a script runs, nor failures) becomes a line; the steps of one drag of a value (`"drag"` key: a fader, a knob, the tempo) collapse to the last, other drags keep every step. `script.stop {name?}` answers `text` and `commands`, and saves it with a `name` |
| `script.save` | `name`, `text?` (else the lines typed that ran, or the last macro) |
| `script.list` | Answers `folder` and `scripts` (names) |
| `view.scriptOutput` | `open?`, `clear?`. Answers `entries` (the last 500 lines run, answers over 4 KB cut short), `recording` (commands so far, or null) and `draft` |

The window's controls: `scripts.prompt` (type with `ui.text`; `Enter` runs, `Tab` completes an id,
`ArrowUp` and `ArrowDown` recall), `scripts.run`, `scripts.hint` (what the command typed takes),
`scripts.list` with its rows `scripts.<n>` (0 is the newest), `scripts.result` (the picked row's
whole answer), `scripts.record`, `scripts.save`, `scripts.clear`. In Tools ▸ Scripts the user's
scripts are `menu.scripts.run.<name>` and the folder `menu.scripts.folder`.

## Control channel

`loopcraft --control <port>` listens on localhost, and a connection signs in first with the control
token (the one the app printed, or the one `--control-token-file <file>` fixed); the framework's
client does that handshake. Then one JSON object per line:

```json
{"id": 1, "method": "ui.click", "params": {"id": "rack.0.step4"}}
```

answers `{"id": 1, "ok": true, "result": …}`. The methods are documented at the top of
[`crates/ui-egui/src/control.rs`](../crates/ui-egui/src/control.rs). `loopcraft-cli control <port>
<method> [params] --control-token-file <file>` sends one request.

For shortcuts, the top-level `"ctrl": true` continues to mean Command on macOS and Control
elsewhere. You can also use `"command": true`. To send physical Control on macOS, pass
`"modifiers": {"ctrl": true}` or include `"command": false` alongside `"ctrl": true`.

Requests are answered in the app's frames. Some systems draw no frames for a window nobody can see
(minimised or hidden, or the screen off or locked: a Wayland compositor stops asking for them), and
then a request that no frame picked up within two seconds fails with an error that starts
`timeout:` and says it was not run. It is never run later: make the window visible and send it
again. A request that was taken on may take up to 30 s to answer. The headless MCP server
(`loopcraft-cli mcp` without `--bridge`) has no window and is not affected.

- `ui.click` takes `"count": 2` for a double-click. A fader goes to 0 dB and a knob returns to
  its default. A mixer strip's head and a playlist track's name ask for a name. A time marker
  selects its section. An automation clip opens in its editor, a note opens its properties, and
  the title bar maximises the window.
- `ui.move` puts the pointer over a control or a point without pressing: its hint, a tool's cursor.
  The headless snapshot example takes `--stdin` to be driven a request at a time the same way.
- `ui.key` takes `"hold": true` for a key that is held (a note of the typing keyboard, Enter on a
  drum pad); `ui.release` with that `key` lets it go.
- The keyboard drives the UI as it does for a person (the manual's
  [Keyboard and screen readers](manual/interface.md#keyboard-and-screen-readers) has every key):
  `F10` puts it on the menu bar, where the arrows, `Enter` and letters walk the menus; `Ctrl+F6`
  goes from panel to panel (to the tab in front, of the playlist and piano roll) and `Tab` through
  a panel's controls; in the rack, the pads, the playlist's pattern list and track headers and the
  mixer the arrows go from cell to cell; on the grid of the piano roll or the playlist they move
  a cursor (it is the UI's own, not part of `engine.inspect`), `Enter` writes a note or places a
  clip there and `Delete` removes it. Record is `Shift+R`, Step edit `Ctrl+E`.
- What the playlist grid's keys do to clips are commands of their own (`playlist.cursorPlace`,
  `playlist.cursorDelete`, `playlist.cursorEarlier`/`Later`/`Up`/`Down`,
  `playlist.cursorEndLater`/`EndEarlier`, `playlist.cursorStartEarlier`/`StartLater`): each takes
  the cursor (`tick`, `track`), with tracks numbered from zero. Omit `clips` to edit the clips
  under the cursor, or supply a nonempty list of clip indexes. A null selection is rejected.
  Moves and trims take a grid `step` in ticks and return the new cursor position. `engine.commands` gives their `scope`,
  `playlist.grid`: their shortcuts work only while the playlist's tracks (`playlist.tracks`)
  have the keyboard, and `options.shortcut` takes a combination
  only from a command of the same scope.
- The performance monitor's read-outs are controls of their own: `performance.load`,
  `performance.peak`, `performance.voices`, `performance.output`, `performance.contended` and
  `performance.allocations`. `ui.widgets` gives their places and their values, the hint bar says
  what each measures.
- `ui.widgets` gives each control's `value` where it has one: what a screen reader is told of it,
  in its own units (`"Position in bars: 5:01:00"` on `transport.position`, `"+3.2 dB"` on a fader or a
  mixer peak read-out, `"Voices: 3"` on `performance.voices`, a knob's setting), read from the
  window's access tree, which already holds them.
- A tool window or dialog that is larger than the workspace (a small window, a large interface
  scale) scrolls: its controls out of sight are still listed by `ui.widgets`, and a click by id
  scrolls to them first.
- `ui.key` `Escape` closes the tool window in front, `Enter` is its primary button where it has one.
- A click by id on a row that is scrolled out of sight in a menu or a list scrolls to it first.
- `file.exit` run as a command closes the window on the next frame, after the question about
  unsaved changes (its buttons are `confirm.save`, `confirm.dontsave`, `confirm.cancel`).
- `engine.inspect` shows the view too: under `view`, which windows are open and which float
  (`floating`), the snap setting (`snap`), and the piano roll's tool, highlighted scale, root and
  ghost switch (`piano`). `piano.snap` and `arrange.snap` are each editor's own snap, `null` while
  it follows the toolbar's; their boxes are `piano.snap` and `playlist.snap` (items `<id>.0`, Main,
  to `<id>.5`, none, then `<id>.6`, Half beat, `<id>.7`, 1/6 step, `<id>.8`, 1/4 step, `<id>.9`,
  1/3 step, `<id>.10`, 1/2 step, `<id>.11`, 1/6 beat, `<id>.12`, 1/4 beat, `<id>.13`, 1/3 beat).
  Execute the command with the same id and a `snap` parameter of `auto` (Line), `sixthstep`,
  `quarterstep`, `thirdstep`, `halfstep`, `step`, `sixthbeat`, `quarterbeat`, `thirdbeat`,
  `halfbeat`, `beat`, `bar`, `none` or `null` (Main).
- `engine.inspect` → `monitor` has what the top bar's load well shows: `load` and `peak` (the
  audio thread's share of its time, 1 = all of it), `memory_mb` (the app's resident memory where
  the platform lets the standard library read it, Linux and Android; `null` elsewhere),
  `dropouts` (blocks the output played as a gap: not rendered, or rendered late) and `voices`. The
  well itself is `monitor.load`: its `ui.widgets` value reads `Load 12%, memory 312 MB, dropouts
  0, voices 3, 48000 Hz, 60 fps`, and a click switches it between the load and the voices.
- `transport.masterPitch {cents}` tunes every instrument by up to 1200 cents either way (audio
  clips keep the pitch they were recorded at); `project.master_pitch` in `inspect`. Its knob is
  `transport.masterPitch`, beside `master.volume`: a drag is one undo step (`"drag"`), a
  double-click goes back to 0, and its value reads `+35 cents`.

## Looking without a window

```bash
cargo run -p loopcraft-ui-egui --example snapshot -- --out ui.png --step '{"method":"ui.key","params":{"key":"F7"}}'
```

renders the real UI offscreen, plays the given control requests, and writes a PNG.

No audio device runs there, so nothing moves the playhead: `harness.advance` with `seconds` plays
that much of the song into nothing. With it, recording can be driven without a sound card:

```json
{"method": "engine.execute", "params": {"command": "transport.record"}}
{"method": "engine.execute", "params": {"command": "transport.play"}}
{"method": "ui.key", "params": {"key": "Z", "action": "down"}}
{"method": "harness.advance", "params": {"seconds": 0.5}}
{"method": "ui.key", "params": {"key": "Z", "action": "up"}}
```

What follows the playhead is read once a frame: while recording, advance by less than the pattern
at a time, so that a wrap is seen.

Audio recording takes a host with an input (the desktop app); the headless harness has none, and
its tests hand the app scripted devices. What an agent can drive anywhere:

- `options.recordAudio`, `tools.recordAudio` (arms everything and plays), `transport.cancelRecording`.
- `playlist.armTrack {track, on?}`: takes land on that track, named after it; `inspect` shows it as
  `options.record_track`.
- `options.punch`, `options.loopRecord`: punch to the time selection (`playlist.selectTime`) or the
  loop region, and a take per pass of the loop. `playlist.useTake {clip, step?}` and
  `playlist.deleteOtherTakes {clip}` choose among the passes.
- `options.monitorInput`; `options.set` with `monitor_track`, `input_channel`, `input_stereo`,
  `mono_files` and `record_offset_ms` (positive moves takes earlier, on top of the latency the
  devices report).
- A MIDI keyboard's touch, without one: `options.velocity {port, curve?, amount?, points?}` sets a port's
  velocity curve (`linear`, `soft`, `hard`, `fixed` or `custom`; kept as `midi_velocity` in `options.get`).
  `points` (`[[struck, played], …]`, MIDI velocities 0–127) are what `custom` runs through, and
  given alone they make the curve custom: `{"port": "Keys", "points": [[32, 48], [96, 88]]}`;
  `channel.bend {channel?, amount}` moves the pitch wheel (-1 to 1 of the channel's `bend_range`;
  while automation is recorded it writes the channel's pitch curve, as a linked `controller.input` writes its target's,
  except on a hosted instrument, which is handed the wheel itself and gets no curve);
  `channel.pressure {channel?, key?, amount}` presses a held key, or every one (for a plugin instrument).
- `record.import {path, tick?, track?, muted?, group?, insert?, start?, end?, channel?, channels?, len?}` places a file as a take, as a host
  does once a take is written; `start` and `end` (fractions of the file, its sampler's region) and `len` (ticks) place part of it, and `channel` and `channels` (1 or 2) the inputs of it that play (given, no frame outside the region is read; channels the file does not have are refused). Left out, `insert` is the one the track is linked to
  (`playlist.track {track, insert}`, `null` unlinks); `null` keeps the channel's own. The engine's `Session::commit_take` takes the compensation in frames
  and reports it as `compensation` in its result.

### Track heights, favourites and tags

| Command | Parameters |
|---|---|
| `playlist.trackHeight` | `height` (points, 16 to 280, or `small`, `normal`, `large`), `track?` (every track when left out). Answers `height`. Pass `drag` to make a run of them one undo step, as the Alt+wheel does |
| `playlist.track` | `height` takes the same as above |
| `playlist.groupTracks` | `from`, `to` (the first and last track of a run), `name?`, `group?` (the id of a group next to the run, which it joins). A track of another group leaves it. Answers `group`, the id. A group is in `track_groups` (`id`, `name`, `color`, `folded`, `muted`), and its tracks carry its id as `group` |
| `playlist.ungroupTracks` | `group` (id). The tracks stay where they are |
| `playlist.trackGroup` | `group` (id), `name?`, `color?`, `folded?` (its tracks out of sight in the playlist; their clips still play), `muted?` (its tracks silent, whatever each is set to). A command that takes `clips` acts on a folded group's clips as on any: pass `"inSight": true` to act as the playlist does, where a member of a clip group on a folded track is left out unless named, and `playlist.moveClips` and `playlist.pasteClips` refuse to land a clip on a folded track |
| `browser.favorite` | `path` (a file) or `item` (a browser row's id, for an instrument, an effect or a preset), `on?` (toggles when left out). Answers the favourites of that kind. An automation clip's row (`browser.automation<i>`) is refused: use `automation.favorite` |
| `automation.favorite` | `automation` (the clip's index), `on?` (`true` or `false`; toggles when left out). Stars the automation clip for the browser's Favourites, or takes its star off. Answers `automation` and `on` |
| `browser.favorites` | The favourite files, then the favourite items, then the open project's starred automation clips as their rows' ids (`browser.automation<i>`) |
| `browser.tag` | `key` (a file's path or a browser row's id), `tag` (or `name`), `on?` (toggles when left out). Answers the key's tags |
| `browser.tags` | Every key with its tags |

Favourites and tags are kept per user (in the library file of the data folder), not per project,
and are no edits: nothing to undo. An automation clip's star is the exception: it is saved with
the project, on the clip itself (it follows the clip when an earlier one is deleted, and another
project's clip in the same place is not starred), and starring it is an edit that undoes.

## Automation ids

`ui_widgets` lists what is on screen. The patterns: `transport.play`, `transport.tempo`, `transport.position` (the song position: a screen reader is told `Position in bars: bar:step:tick`, or `Position in time: minutes:seconds:centiseconds` once a click or its right-click menu `transport.position.menu` switches it; the choice is the `position_in_time` preference),
`view.mixer`, `snap`, `pattern.picker` (its rows are `pattern.picker.<n>`), `rack.<channel>.step<n>`, `rack.<channel>.volume`,
`rack.<channel>.name`, `playlist.grid`, `playlist.clip.<n>`, `playlist.track<n>.mute`, `playlist.track<n>.arm`, `playlist.track<n>.more` (the
track's menu key; it and the arm light only on a track 40 points tall or more), `playlist.group<id>.fold`, `.mute` and `.name` (a
group's header row; its menu `playlist.group<id>.menu.<item>`), `playlist.scroll.x` (the overview over the ruler:
drag its window to scroll, its edges to zoom), `playlist.marker.<id>` (a tab of the marker lane, by the marker's id: click, drag, double-click), `piano.grid`,
`piano.note<n>`, `piano.keys`, `piano.ruler`, `piano.tool.<tool>`, `piano.channel`, `piano.stamp`,
`piano.tools` (its entries are `piano.menu.<item>`, a tool's dialog `piano.menu.dialog.<tool>` with
the controls `piano.dialog.<param>`, `piano.dialog.go`), `piano.view`, `mixer.<insert>.volume`, `mixer.<insert>.mute`,
`mixer.<insert>.peak` (its value is the peak held, in dB), `mixer.slot<n>`, `mixer.slot<n>.mix`, `mixer.layout`, `mixer.scroll`,
`plugin.<target>.<param>`, `browser.plugin.<kind>` (and `browser.plugin.<kind>.star` under the pointer or starred),
`browser.options` (its menu `browser.options.menu.<tab id>`, `.collapseAll`, `.back`, `.addFolder`, `.clearTags`),
`browser.collapse`, `browser.back`, `browser.tab.favorites`, `browser.tags` (its menu `browser.tags.menu.<tag>`, `.clear`),
`browser.search`, `browser.reveal`, `browser.find`, `browser.about` (a read-out: the selected file's path), a browser row's
`<row>.menu.tags.<tag>` and `<row>.menu.tags.new`, `panel.<window>.float`, `panel.<window>.close`,
`prompt.text`, `prompt.ok`, `prompt.cancel`.

Menus and lists are controls while they are open:

| What | Id |
|---|---|
| The menu of a control, or of the row or strip it is in (a right-click, or a click where the control is a menu) | `<control>.menu.<item>`: `rack.0.menu.rotateLeft`, `mixer.3.menu.rename`, `playlist.track2.menu.rename`, `mixer.slot1.menu.reverb` |
| An entry of a submenu of it | `<control>.menu.<submenu>.<item>`, after a click on `<control>.menu.<submenu>` |
| The rows of a drop-down | `<control>.<n>`, from 0: `piano.channel.2`, `pattern.picker.1` |
| The main menu bar | `menu.file`, `menu.edit`, `menu.add`, `menu.patterns`, `menu.view`, `menu.options`, `menu.tools`, `menu.help` |
| A command in the main menu | `menu.<command id>`: `menu.file.save` |
| A template under File ▸ New from template | A starter is `menu.file.newFromTemplate.<id>` (`menu.file.newFromTemplate.mixing`); one of the user's own is `menu.file.template.<n>`, from 0 in the order they follow the built-in names in `file.templates`, after a click on `menu.file.sub.newFromTemplate` |
| A submenu of the main menu | `menu.<name>.sub.<submenu>`: `menu.file.sub.export` |
| An instrument in the Add menu, a link in the Help menu | `menu.add.<kind>`, `menu.help.<link>` |
| The menu of a clip on the playlist's grid, and of an automation point | `playlist.menu.<item>`, `playlist.point.<item>` |
| The handles of an audio clip: its fades and its gain | `playlist.clip.<n>.fadeIn`, `playlist.clip.<n>.fadeOut` (drag along the clip; with `alt`, up or down by more than 6 pixels picks the curve), `playlist.clip.<n>.gain` (drag up or down, 4 pixels a decibel; a double-click is 0 dB) |
| The dialog of a clip tool that takes numbers (`playlist.menu.consolidate`, `.pitch`, `.fitBars`, `.chop`, `.stripSilence`) | `piano.dialog.<param>` with `.less` and `.more`, `piano.dialog.go`, `piano.dialog.cancel`: the piano roll's tool dialog, on a clip. Its settings are in `view.piano.dialog` |
| The piano roll's Tools menu (also a right-click on empty space), and its View menu | `piano.menu.<item>`, `piano.view.<item>` |
| The submenus of those menus, which open on a click | `piano.menu.chord`, `piano.menu.flip`, `piano.menu.transpose` (entries `piano.menu.<submenu>.<item>`: `piano.menu.transpose.octaveUp`); a clip's `playlist.menu.gain` (entries `playlist.menu.gain<dB>`: `playlist.menu.gain-6`) and `playlist.menu.fadeCurve` (`playlist.menu.curveLinear`, `curveEqualPower`, `curveSCurve`); a track's `playlist.track<n>.menu.height` |

`<item>` is the entry's label in camel case (`Rotate left` is `rotateLeft`) or the id of what it
stands for (a plugin kind, `color<n>`).
