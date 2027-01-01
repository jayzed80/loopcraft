# Audio editor

What you can do here: cut, paste, fade, level, stretch, repitch, repair and process the sample of a
Sampler channel (or of a Drum Pads pad) without ever changing your original file, and process a
whole folder of files in one go.

Open it with **Edit** on the waveform in a [Sampler](instruments.md#sampler) window, with **Edit**
on a pad in a Drum Pads window, or with **Edit sample…** in an audio clip's menu in the
[playlist](playlist.md).

![The audio editor with part of the demo song selected and two markers](images/audio-editor.png)

## Selecting, listening and looking

- Drag over the waveform to select part of it. A click puts the cursor there and clears the
  selection; a double-click selects everything. With **Snap** lit, the selection's edges land on the
  nearest zero crossing, where a cut makes no click.
- **Play** plays the selection, or from the cursor on; **Stop** stops it. Click the ruler to put the
  cursor there, drag along it to scrub.
- **−** and **+** zoom out and in and **Fit** shows the whole sample. Scroll to move along;
  <kbd>Ctrl</kbd>+scroll zooms.
- **Spectrum** shows the spectrum over time instead of the waveform: low notes at the bottom, high
  at the top, louder brighter. A long sample fills in over a moment. **Sum** shows the channels
  mixed into one. **Bars** numbers the ruler in bars and beats at the song's tempo instead of seconds.
- The line above the waveform gives the channel's and the file's name, the sample rate, the channel
  layout and the length, the selection, and how loud the selection is: its peak, its RMS level and
  its loudness in LUFS.
- **Marker** marks the cursor (a flag in the ruler); right-click a flag to remove it. Where a Slicer
  plays the same file, its cuts show as faint lines.
- **To slicer** (`audio.markersToSlicer`) makes a Slicer channel that starts a slice at each marker.
  The sample as you hear it (with the edits and the gain envelope) is written as a new file,
  `<name> slices <n>.wav`, with the markers in it as cue points, and the Slicer plays it in Markers
  mode. The edits stay in the editor, not yet applied. A Slicer has 68 keys (C5 up), so it takes
  67 markers inside the sample at most; with more it says so and writes nothing. The file is a
  32-bit float WAV, so nothing over full scale is clipped; a sample whose file would be too large to
  load again (over 2 GB, or over 268,435,456 frames) is refused the same way. **To pads** makes a Drum
  Pads kit of the stretches between the markers instead.

![The audio editor showing the spectrum over time of the demo song](images/audio-editor-spectrogram.png)

## Edits

Each key acts on the selection, or on the whole sample when nothing is selected. An edit that
needs a selection says so in the hint bar. The boxes along the bottom set what the keys do.

| Key | What it does |
|---|---|
| Cut, Copy | Takes the selection into the editor's clipboard (Cut removes it) |
| Paste | Puts what was cut or copied in place of the selection, or in at the cursor: from this sample or another, converted to its rate and channels |
| Mix paste | Mixes what was cut or copied into the sound from the cursor |
| Trim | Keeps the selection and removes the rest |
| Delete | Removes the selection and closes the gap |
| Silence | Replaces the selection with silence |
| Insert silence | Puts the length in the **Silence** box in at the cursor |
| Reverse | |
| Fade in, Fade out | Along the shape in the **Fades** box: linear, equal power, S-curve, fast start or slow start |
| Loop | Crosses the end over into the start so the Sampler loops without a click |
| Repair | Draws a smooth curve across a short selection: select a click, closely zoomed, and press it |
| Normalise | Brings the peak to the level in the **Normalise to** box |
| Loudness | Brings the loudness to the LUFS in the **Loudness** box; the peak never goes over full scale |
| Gain | Changes the level by the decibels in the **Gain** box |
| Remove DC | Removes a constant offset |
| Gate | Silences what stays under the **Threshold**, opening a moment early and closing a moment late |
| Trim silence | Removes what lies under the **Threshold** at both ends of the sample |
| Stretch | Makes the selection as many times as long as the **Stretch** box says, at its own pitch |
| Pitch | Moves the selection up or down by the semitones in the **Pitch** box, keeping its length. **Quality** Tonal keeps notes whole, Rhythmic keeps the attack of every hit |
| Effect | Runs the effect in the **Effect** box over the selection: one of the mixer's effects as you set it there (every one loaded in a slot, even one hidden in **Options ▸ Manage plugins**), or a built-in effect with a **Preset**: the ones Manage plugins offers, the ★ favourites first. With a **Tail**, what rings on after the selection is mixed over what follows. It renders in the background; the render strip shows how far it is |
| Resample | Converts the whole sample to the **Rate** |
| To mono | Mixes the channels into one |
| Tempo | Finds the tempo from the hits; **Use as stretch tempo** then makes it the Sampler's own |
| To pads | Makes a Drum Pads channel with a pad for each stretch between the markers (16 at most) |
| To playlist | Puts the selection, or the whole sample with nothing selected, in the [playlist](playlist.md) as a new audio clip at the song position, on the first unlocked track that plays (neither it nor its track group is muted; a soloed track plays even when its group is muted) and has no clips, else the first unlocked track that plays, else the first unlocked track with no clips, else the first unlocked track. <kbd>Shift</kbd>+<kbd>C</kbd> over the window does the same. What you hear (the edits and the gain envelope) is written as a new file, `<name> clip <n>.wav`, played by a Sampler channel of its own; the editor's sample and its edits stay as they are. One step of the project's undo takes the clip and its channel away |

The **pencil** draws the samples themselves: light it, zoom in until the samples show, and drag.
**Envelope** draws a gain envelope over the sample: click to add a point, drag one to move it,
right-click it to remove it. It is heard when you play and written when you apply.

## Undo, and applying the edits

The editor keeps its edits to itself until you apply them. The undo and redo keys at the top, or
<kbd>Ctrl</kbd>+<kbd>Z</kbd> and <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>Z</kbd> over the window, step
through them; <kbd>Ctrl</kbd>+<kbd>X</kbd>, <kbd>C</kbd> and <kbd>V</kbd> cut, copy and paste, and
<kbd>Shift</kbd>+<kbd>C</kbd> sends the selection to the playlist.
**Revert** drops them all.

**Apply** (or closing the editor, opening it on another sample, or choosing **Save** when you leave the
project) writes them, under the envelope,
as one new WAV named after the sample with "edit 1", "edit 2" and so on, into a `recordings` folder
beside the project (in the user data folder for a project never saved, or when LoopCraft closes without
asking), and points the channel at
it. That is one step of the project's undo, which points the channel back at the file before. An
edit that moves sound in time puts the Sampler's start, end and loop back to the whole file.

## Processing a folder

Right-click a folder in the [browser](browser.md) and choose **Process…**. Tick what to do to each
file (trim the silent ends, mix to mono, convert the rate, normalise) and where the new files go:
a folder beside it, "processed", unless you choose another. **Process** works through every audio
file of the folder in the background and writes each as a WAV; the originals are never written
over, and a file that cannot be read is skipped and named in the result.

## Known limits

- One sample at a time, of a Sampler channel or a Drum Pads pad.
- The editor keeps its last 100 edits, and the sound of as many of them as fit in about 128 MB;
  older ones are made again when you step back to them, which takes a moment on a long sample.
- Markers belong to the editor and are not saved in the sample's own file: **To slicer** writes
  them into a new file.
- The tempo is read from the first two minutes, between 60 and 200 BPM.
- The files of undone edits stay on disk until you remove them. The web app cannot apply edits.
- Edits and effects were checked by the files they wrote and by measurements, not by ear.
