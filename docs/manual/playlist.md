# Playlist

What you can do here: arrange patterns, audio clips and automation clips along tracks to make a
song; keep several arrangements of it; cut, copy and move whole stretches of time; loop a region;
and mark sections, or make them jump, pause, stop or start recording.

Open it with <kbd>F5</kbd>. The transport must read **SONG** (<kbd>L</kbd>) for Play to play it.

![The playlist: tools, the pattern list, track names, the ruler with two markers, a loop region and a time selection, and the demo song's clips with an audio clip on track 6](images/playlist.png)

## Layout

- **Tools** at the top left, then **Follow the playhead**, **FIT** (zoom to fit the song,
  <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>F</kbd>) and **SEL** (zoom to the selected clips or time,
  <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>E</kbd>), **BPM**, which shows the
  [tempo and signature lane](#tempo-and-time-signature) under the ruler, and **ARR**, the
  [arrangements](#arrangements). Turn on **STR** to stretch audio clips by dragging either edge.
  The snap box defaults to **Main**, which follows the toolbar's snap. Pick a separate grid for playlist clips and time markers without changing the piano roll.
  The grid shows where clips snap. With **Line**, it starts at beats. Zoom in for steps and fractions
  of a step, or zoom out for bars and groups of bars.
  In a narrow window the snap box moves below the title bar. The title says which arrangement the playlist shows.
- **The list at the left**: the project's patterns, and under them its automation clips. Click one
  to select it (<kbd>Space</kbd> from the keyboard); the draw and paint tools then place it.
  Double-click a pattern, here or as a clip in the playlist, to open it for editing
  (<kbd>Enter</kbd> on a pattern in the list does the same, and so does the pencil key at the
  right end of its row, **Open for editing**). A pattern the channel rack can show as
  steps opens there, and its channels are brought into view if the rack's group filter hides
  them all. A pattern with melodic notes, or with steps past the 64th that the rack's rows can't
  reach, opens in the piano roll on the first channel that has such notes. With
  **Options ▸ General settings ▸ Always open piano roll** on, every pattern opens in the piano roll.
  A pattern clip opens the piano roll at the pattern's first bar; with **Piano roll at clicked bar**
  on, it opens at the bar of the pattern under the pointer, counting what the clip trims off its start.
  <kbd>Ctrl</kbd>+click patterns to pick several, or <kbd>Shift</kbd>+click to pick every one from
  the selected pattern to the one you click; a plain click picks one again. Right-click a pattern
  and choose **Transpose…** to move every note of the picked patterns (or of that pattern alone,
  when it isn't picked) up or down by the semitones you give, as one undo step. Every clip of
  those patterns plays the change, and the other patterns stay as they are: transpose the melodic
  patterns split from a pattern and leave the drums alone. If you edit the project before applying
  the transpose, the dialog closes. Reopen it from the patterns you want to change. Moving, renaming or editing
  a pattern clears the picks, as does stepping through undo or redo. Applying the transpose keeps
  the picks for another change. The arrow at the picker's left edge marks the pattern a click on the grid places,
  whether it is picked or not.
- **Track headers**: the name, and on a track 40 points tall or more a second line with the menu
  key (**…**), the padlock, the record-arm light and the mute light.
- **The overview** across the top: the whole song in miniature, each clip a short block in its
  colour on its track's row, with the stretch the grid shows as a lighter window. Drag the window
  to scroll, drag either of its edges to zoom, click elsewhere to centre the grid there. It is the
  playlist's scroll bar across; the one down the tracks is at the right.
- **The ruler** with bar numbers; under it the [marker lane](#time-markers) while the song has
  markers; then the grid.

Drag with the middle mouse button to move around the grid. With <kbd>Ctrl</kbd> held, dragging up
makes the track you pressed on taller and down shorter (one step to undo); with <kbd>Alt</kbd>, up
zooms in time and down zooms out.

Any kind of clip can go on any track.

## Tools

| Tool | What it does |
|---|---|
| Draw | Click to place the selected pattern. Drag a clip to move it, drag either edge to resize it |
| Paint | Drag to lay copies of the selected pattern end to end along a track |
| Delete | Click or drag over clips to remove them |
| Mute | Click a clip to mute or unmute it. Drag across clips to mute or unmute them all: the first clip you touch flips, and every clip after it takes the same state. A clip's mute is its own, apart from the track's mute switch. The stroke undoes in one step |
| Slice | Click a clip to cut it in two at the grid (a reversed audio clip can become three: see the notes below). Drag up or down across lanes to cut every clip you cross (and no other clip of its group) at the grid line nearest where you let go; <kbd>Esc</kbd> calls the stroke off. The cuts undo together |
| Select | Drag a box around clips, click one to pick it, drag the selection to move it |

With any tool:

- Right-click a clip to delete it; drag with the right button to delete every clip you pass over (only those: not the rest of their groups).
- <kbd>Shift</kbd>+click adds a clip to the selection; <kbd>Shift</kbd>+drag drags a copy.
  Hold <kbd>Shift</kbd>+<kbd>V</kbd> while you drag a pattern clip to drop a copy with its own copy of the pattern, so
  you can edit it without changing the other clips. The copy keeps the clip's trim, and undo removes the clip and the pattern together.
- <kbd>Ctrl</kbd>+click slices a clip; <kbd>Ctrl</kbd>+drag on empty space selects.
- <kbd>Alt</kbd> while dragging leaves the grid.
- <kbd>Ctrl</kbd>+<kbd>X</kbd>, <kbd>C</kbd>, <kbd>V</kbd> cut, copy and paste the selected clips;
  <kbd>Ctrl</kbd>+<kbd>B</kbd> duplicates them to the right; <kbd>Delete</kbd> removes them.
  <kbd>Shift</kbd>+drag anywhere on the ruler to set the repeat spacing for the selected clips.
  For example, select a one-bar clip at bar 3, mark four bars elsewhere on the ruler, then press
  <kbd>Ctrl</kbd>+<kbd>B</kbd> twice. The copies start at bars 7 and 11.
  <kbd>Shift</kbd>+click the ruler to clear the time selection. Copies then use the full span
  of the selected clips, from their earliest start to their latest end. Select the original clip
  and duplicate it again to place a copy at bar 4.
- <kbd>Ctrl</kbd>+<kbd>E</kbd> splits the selected clips at the playhead; <kbd>Ctrl</kbd>+<kbd>F</kbd>
  crossfades the selected audio clips (see [Crossfades](#crossfades)). Both work while the pointer is
  over the playlist and clips are selected.
- **Quantize clips** defaults to <kbd>Shift</kbd>+<kbd>Q</kbd>. Change it under **Options ▸ Keyboard shortcuts**.
  Each selected clip start moves to the nearest line of
  the playlist's snap on its own, so with Step snap clips at ticks 22 and 50 land at 24 and 48.
  Lengths, offsets and tracks stay; with snap set to (none) nothing moves. It works with the pointer
  over the playlist or while the playlist's grid has the keyboard.

A pattern clip that starts inside a note (one trimmed or sliced from the left) plays only the notes
that start inside it. Turn on **Options ▸ Play cut-off notes in clips** and it also plays what is
left of a note already sounding at the cut. When playback runs through both pieces of a slice,
the note rings across the cut. Starting playback or a range export at the cut plays the remaining
part from there. If a channel delay puts the note's start after the cut, the note still starts
at that later time and plays for its full length. An *As heard* MIDI export of the song follows
the same timing. The choice is kept with the project.

## The clip menu

Click the small triangle at a clip's top right corner, or <kbd>Alt</kbd>+right-click the clip.

| Item | What it does |
|---|---|
| Mute, Duplicate | |
| Slice at the playhead | Cuts the clip where the playhead is, when it is inside the clip |
| Quantize start times | Moves the start of the clip, or of each selected clip, to the nearest snap line (default shortcut <kbd>Shift</kbd>+<kbd>Q</kbd>) |
| Split selected at the playhead | Cuts every selected clip the playhead lies inside (<kbd>Ctrl</kbd>+<kbd>E</kbd>) |
| Make unique | Gives a pattern clip its own copy of the pattern, an audio clip its own sampler channel. Both samplers use the original WAV, so you can retune one placement independently. An automation clip gets its own copy of the curve, to edit without changing the other clips of that curve. Unfreeze a frozen track first. |
| Replace with full pattern | Choose another pattern. This clip stays in place and plays the replacement from its beginning for its full length. |
| Replace pattern and keep trim | Choose another pattern. This clip keeps its position, source offset and length. A clip trimmed to its second bar plays the replacement's second bar. |
| Group, Ungroup | With two or more clips selected: they then move, mute and delete as one while **Options ▸ Enable groups** is on |
| Consolidate selected clips to audio… | Bounces the clip, or the selected clips, in place: see below |
| Select all of this source | Selects every clip of the same pattern or sound |
| Select stacked clips | Selects every clip that lies exactly on top of another on its track (same start and length), leaving the lowest of each stack unselected |
| Select overlapping clips | Selects every clip that overlaps a lower clip on its track, however much, leaving the lowest. Clips that only touch end to start do not overlap |

To remove just the selected layers when clips are grouped, turn off **Options ▸ Enable groups**,
press <kbd>Delete</kbd> over the Playlist, then turn groups back on. With groups enabled, Delete
also removes other clips in the same groups.

Automation can get the selected clip indices from the `clips` result of `playlist.selectStacked`
or `playlist.selectOverlapping`. Both commands skip the hidden originals on frozen tracks.

Undo after either replacement restores the clip's original pattern and trim.

### Consolidating clips to audio

**Consolidate selected clips to audio…** opens a small dialog, then renders the pattern and audio
clips you selected, from the start of the first to the end of the last, into one WAV in the
project's `recordings` folder (`Consolidated 1.wav`, `Consolidated 2.wav`…) and puts one audio clip
in their place, on the topmost of their tracks.

| Setting | What it does |
|---|---|
| Tail (seconds) | How long the render goes on past the last clip while something still rings (a reverb, a delay). 0 stops at the end of the last clip. The new clip is as much longer as the tail turned out to be |
| Through effects | On: the sound goes through the channels and their mixer tracks, effects included. Off: the mixer tracks' effects and levels are left out, and the new clip is routed to the mixer track the clips played through (when they shared one), so the effects still apply and can still be changed |

The master's effects and level are never in the audio: the new clip plays through the master like
everything else.

It renders in the background (the strip in the corner shows it; see
[Files](files.md#renders-in-the-background)) and the clips are swapped, as one undo step, when it is
done. If you move, change or delete one of them in the meantime, the playlist is left as it is and
the audio is kept in the folder: the notice says so. Undo brings the clips back; the WAV stays on
disk.

A frozen track's clips are not consolidated: unfreeze the track first.

The command `playlist.consolidate` also takes a `track` with a `start` and an `end` instead of
clips; `effects` and `tail` are the dialog's two settings.

## Audio clips

An audio clip is drawn with its waveform. Make one by dragging a sound from the
[browser](browser.md) onto the grid, by **File ▸ Import ▸ Audio file…**, by recording (see
[Recording](recording.md)) or by rendering a pattern (**Patterns ▸ Quick render as audio clip**).
Each one plays a sampler channel that is added to the rack.

![The menu of an audio clip](images/playlist-audio-clip-menu.png)

Its menu adds:

| Item | What it does |
|---|---|
| Edit sample… | Opens the [audio editor](audio-editor.md) |
| Reverse / Play forwards | |
| Gain | The clip's own level |
| Remove fades | |
| Fade curve | Straight, equal power or S-curve, for both fades |
| Crossfade | Fades the clip into its neighbours: see [Crossfades](#crossfades) |
| Pitch and stretch… | The clip's own transpose (±24 semitones), fine pitch (±100 cents), stretch (0.25 to 4 times as long) and Keep length (repitch at the same length) |
| Stretch mode: Resample (change pitch) | Links pitch to playback speed when stretching this clip. Turn it off to preserve pitch. |
| Fit to bars… | Stretches the clip to last that many bars |
| Reset stretch | Returns the factor to 1 and keeps the same part of the sample. If the factor is already 1, it switches off Keep length. |
| Chop at transients… | Cuts the clip at the hits of its sample. Sensitivity sets how faint a hit still cuts |
| Chop at markers | Splits at embedded WAV cue points and keeps the audio before the first cut. Fades continue through each cut. The cuts follow the clip's offset, stretch and pitch, the sampler's pitch, tempo, loop and amp delay, and the song's tempo. Disabled when the clip or its sampler plays backwards, or no cue plays inside the clip (a sampler loop ends before the cues after it) |
| Strip silence… | Takes the silent stretches out and leaves what sounds as clips of its own. Threshold is the level below which it counts as silence; the shortest silence is in milliseconds |

Chopping and stripping silence are each one undo step, and need a clip that plays forwards.

### Handles on an audio clip

| Handle | What it does |
|---|---|
| White square at each top corner | Drag along the clip to set the fade in and the fade out. <kbd>Alt</kbd>+drag up bends the fade to equal power, down to an S-curve, back level to a straight line |
| Orange square in the middle | The clip's gain: drag down for quieter, up for louder. The level shows over the handle and in the clip's name; a line across the clip shows a gain that is not 0 dB. Double-click for 0 dB |
| Either edge of the clip, with <kbd>Shift</kbd> (or **STR** enabled) | Stretches the clip from the dragged edge, keeping the opposite edge fixed. By default pitch is preserved; enable **Resample** on the clip to link pitch and speed. Without <kbd>Shift</kbd> (and **STR** off) the edge trims or uncovers the sample, as for any clip |
| Inside the clip, with <kbd>Ctrl</kbd>+<kbd>Alt</kbd> | Slides what the clip plays under it, without moving the clip. It stops where the sample starts and ends |

The fade and gain handles sit in the upper half of the clip: take hold of an edge below them.

### Crossfades

When two audio clips of the same sound overlap on a track, **Crossfade** (or
<kbd>Ctrl</kbd>+<kbd>F</kbd> with one or both selected) sets the fade out of the first and the fade
in of the second to the length of the overlap. The two fades show as an X over the overlap.

- Two clips that only meet are first made to overlap by a sixteenth: the first plays on and the
  second starts earlier, each as far as its sample has audio there. If neither has any, nothing is
  crossed over.
- The crossfade is equal power, which keeps two different sounds as loud across it. For two clips
  that play the very same audio, choose **Fade curve ▸ Straight** or **S-curve** afterwards: those
  add up to the sound as it was.

### Stretch and pitch

- A clip's **stretch** makes it longer or shorter at the same pitch. The stretched audio is made in
  the background the first time; until it is ready the clip plays unstretched. The quality is the
  sampler's **Stretch quality** (Tonal or Rhythmic). Turn on **Resample** to link pitch and speed
  alongside any **Transpose** and **Fine** tuning: with no separate tuning it plays the sample
  directly without time-stretching, and with Transpose or Fine set it combines the tape-speed pitch
  shift with that tuning while preserving the stretched length.
- Shift-dragging either edge (or dragging either edge with **STR** on) or choosing **Fit to bars**
  keeps the part of the sample you hear, including on a transposed clip. When the fit lands at a
  stretch of 1 on a transposed clip, **Keep length** turns on so the pitch doesn't change the fitted
  length.
- A clip's **pitch** on an unstretched clip plays the sample faster or slower, so what the clip
  plays gets shorter or longer. On a stretched clip the pitch changes and the length stays. To
  repitch without changing the length at a stretch of 1, switch on **Keep length** in Pitch and
  stretch…: the clip then plays a stretched copy at its pitch, as long as the sample.

## Tracks

Double-click a track's name to rename it. Right-click it, or click its menu key (**…**), for its menu.

**Height**: <kbd>Alt</kbd>+wheel over a track's header (or over the grid) makes it 6 points taller
or shorter a notch, from 16 to 280 points (48 to start with); <kbd>Alt</kbd>+<kbd>Shift</kbd>+wheel
does it to every track. One turn of the wheel is one step to undo. Under 40 points a track keeps
only its name and mute light; arm it for recording from its menu.

| Item | What it does |
|---|---|
| Rename…, Color… | |
| Mute, Solo | Solo mutes every other track; again brings them back. The light beside the name does the same: click to mute, right-click to solo |
| Mute all clips, Unmute all clips | Mutes or unmutes every clip on the track, as the Mute tool does, in one step to undo. Only this track's clips change, not the rest of their clip groups; the track's mute switch stays as it is, and so do the originals hidden behind a frozen clip (Unfreeze still brings them back as they were). Use it to bring back clips a consolidate muted. Greyed out on a track with no clips |
| Arm for recording | Audio takes land on it, as the record-arm light does |
| Lock to content | The track then takes only clips of what it already holds; a padlock shows on it |
| Freeze to audio / Unfreeze | Plays the track's clips as one rendered audio clip, and brings them back: see below |
| Insert track above, Delete track, Move up, Move down | Clips move with their track |
| Height | Small (24), normal (48) or large (80 points); <kbd>Alt</kbd>+wheel gives any other |
| Mixer track | Routes sounds dropped on this lane to the chosen mixer track. The link follows the mixer track when it moves. Deleting the mixer track or choosing **None** clears the link |
| Group with the track below, Take the track below into the group, Ungroup | See [Track groups](#track-groups) |

### Track groups

A group gathers tracks that follow one another, such as the drums spread over several tracks, under
a header row of its own. **Group with the track below** in a track's menu starts one with that track
and the next, named *Group 1* and in the first track's colour; **Take the track below into the
group**, from the group's last track, makes it one longer.

The header row sits above the group's first track:

- The arrow at its left folds the group: its tracks go out of sight, and the row shows where their
  clips lie. Their clips go on playing, out of reach of edits: they drop out of the selection,
  **Ctrl+A** and the keyboard cursor pass them by, and the members of a clip group on folded
  tracks stay where they are when the rest is moved or deleted. Nothing lands on the row or on
  the folded tracks: a click, a drop or a paint stroke over the row lays nothing, a clip dragged
  over it keeps its track and moves only in time, a paste with the pointer over it goes to the
  copied clips' own tracks, and a move or a paste (an insertion paste too) that would take one of
  several clips onto a folded track is refused. **Ungroup** on a clip leaves its clip group's
  members on folded tracks grouped. The arrow again unfolds it.
- The light at its right mutes every track of the group, whatever each is set to itself; again
  brings them back. A muted group is left out of an export and the MIDI output as a muted track
  is. **Solo** on one of its tracks lets that track be heard; the group is muted again when the
  solo ends, or once any track's mute is set by hand.
- Double-click its name to rename it. Right-click it for **Rename…**, **Color…** and **Ungroup**,
  which leaves the tracks where they are.

A group's tracks stay together. A track inserted or moved between two of them joins the group; one
moved away from them leaves it, and a group goes with its last track. **Reset empty playlist
tracks** leaves each track it resets in its group. Each arrangement has its own
groups, and **Clone arrangement** copies them.

### Freezing a track

**Freeze to audio** renders the track's pattern and audio clips through their channels and mixer
effects (not the master's) into `Frozen 1.wav` in the `recordings` folder and plays that file in
their place, as one audio clip named "(frozen)". It renders in the background, like a consolidate.
Use it to save processor load on a finished track.

- The original clips stay in the project, muted and hidden behind the frozen clip. They are saved
  with the project, so **Unfreeze** brings them back after a save and reload too, not only by undo.
- **Unfreeze** removes the frozen clip from the current arrangement and unmutes its originals.
  If another clip uses the render, its channel stays available. The WAV stays on disk.
- Until then the originals are left out when you edit a clip group they are in, and when
  **Select all** or another command selects clips.
- Clips that were muted when you froze the track are left alone.
- While a track is frozen, edits to its channels and effects are not heard on it until you unfreeze
  and freeze again.

## The ruler

- Click or drag to move the song position. With **Remember start position** on (Options menu, or
  right-click the Stop button), Stop
  goes back to the position you last set instead of the start, so every take starts there.
- <kbd>Ctrl</kbd>+drag sets the **loop region**: in song mode, playback loops over it.
  <kbd>Ctrl</kbd>+click clears it.
- <kbd>Shift</kbd>+drag makes a **time selection**. <kbd>Shift</kbd>+click clears it.
- Right-click outside a time selection adds a **time marker** there. <kbd>Alt</kbd>+<kbd>T</kbd> adds
  one at the playhead. <kbd>Alt</kbd>+<kbd>Right</kbd> and <kbd>Alt</kbd>+<kbd>Left</kbd> jump to
  the next and the previous marker.

### Time markers

While the song has markers, a lane under the ruler shows each as a tab in the colour of what it
does, with a line down the grid. Click a tab to jump to the marker. Double-click the tab to jump
there and select the time up to the next marker, or to the song end for the last marker.
<kbd>Ctrl</kbd>+click the tab's left edge to select the same range while keeping the playhead
in place. Press <kbd>Tab</kbd> to reach a marker and <kbd>Enter</kbd> to jump to it. Press
<kbd>Ctrl</kbd>+<kbd>Enter</kbd> (<kbd>Cmd</kbd>+<kbd>Enter</kbd> on macOS) to select its section
without moving the playhead. Drag the tab to move the marker on the grid, or hold <kbd>Alt</kbd> to move it off
the grid. The tab previews its destination. The whole drag is one step to undo. Right-click for the marker menu.
Press <kbd>Enter</kbd> on a time signature flag to edit it. With a marker or time signature flag
focused, press <kbd>Delete</kbd> or <kbd>Backspace</kbd> to remove it. The initial time signature stays in place.

### What a marker does

Right-click a marker to rename it, choose what it does in song mode, or delete it.

![The right-click menu of a time marker](images/marker-menu.png)

| Kind | Colour | What it does |
|---|---|---|
| Marker | Accent | Names a place |
| Loop back from here | Green | Playback that reaches it goes back to the marker before it, or to the start of the song |
| End the song here | Red | The song ends here: playback wraps or stops, and an export is this long |
| Jump to another marker | Blue | Playback goes on at the marker you pick in its submenu, or at the start of the song. Moving that marker takes the jump with it |
| Pause here | Amber | Playback stops on the marker; Play goes on from it |
| Stop here | Salmon | Playback stops and goes back to the start, as Stop does: with **Remember start position** on, to the position you last set instead |
| Start recording | Pink | Record turns on as the song passes it |
| Skip to the next marker | Teal | Playback passes over what lies between it and the next marker |

The song acts on a marker it reaches by playing, not on one it starts or lands on, so Play from a
pause marker plays on. An export plays the song through once: it passes over pause and recording
markers, and each jump marker jumps once, so a jump back repeats a section once and still ends.

**Quantise jumps** in the same menu makes every jump wait for the next beat, bar, 2 or 4 bars: a
jump marker's, and one you ask for while the song plays (a click on the ruler or a marker, or
<kbd>Alt</kbd>+<kbd>Right</kbd>). With **None** a jump is made at once. It is kept with the project.

- A loop region you set on the ruler wins over loop markers.
- With several loop markers, the next one after the playhead counts. Move the playhead past a loop
  marker to play what follows it.

## Arrangements

A project can hold several arrangements of its song: a full mix, a radio edit, a sketch. Each has
its own playlist tracks, clips and markers; the patterns, channels, automation clips and mixer are
the same in all of them. The playlist shows one, and song mode plays and exports that one.

Click **ARR** in the tool strip for the list: pick one to show it, or **New arrangement** (an empty
one), **Clone** (a copy of the one shown), **Move up**, **Move down**, **Delete** and **Rename…**.
Each is one step to undo. A pattern, channel or automation clip you delete goes from every
arrangement; a project keeps one arrangement at least, and one from before there were several
opens as one.

To layer another arrangement over the one shown, choose **ARR ▸ Layer in** and pick the source
arrangement. The copies keep their tracks and their timing, including any silence before the first
clip. To place them relative to a bar, <kbd>Shift</kbd>+drag on the ruler first. The start of the
selection becomes the source arrangement’s bar 1. To layer at the song start, clear the selection
with <kbd>Shift</kbd>+click on the ruler first. Existing clips stay in place, the source keeps
its clips, and one undo removes the layer.

## Tempo and time signature

A song can change its time signature and its tempo as it goes. **BPM** in the tool strip shows a
lane under the ruler for both.

![The tempo and signature lane under the ruler, with three signature changes, the tempo curve and the lane's menu](images/tempo-lane.png)

- The **line** is the tempo along the song: the project's tempo, and the curve of a tempo
  automation clip where one lies. The tempo and the signature at the playhead are written at the
  left.
- Each **flag** is a change of time signature. The first one, at the start, is the project's own
  signature (**Patterns ▸ Set time signature**), unless a time selection from the start of the song
  was given a signature of its own: then that flag is this arrangement's opening signature, and
  changing or deleting it affects only this arrangement (deleted, the song opens in the project's
  signature again). Patterns and the other arrangements keep the project's signature.

| To | Do this |
|---|---|
| Add a signature change | Right-click the lane, **Add signature change here…**, and type it (`3/4`, `7/8`). It goes to the nearest bar line |
| Move a signature change | Drag its flag. It moves by whole bars, and stops before the next change |
| Type another signature for it | Double-click its flag, or right-click it and choose **Change…** |
| Delete a signature change | Right-click its flag, **Delete** |
| Put a stretch of the song in another signature | Select the time on the ruler (see [Time selection](#time-selection)), right-click the lane, **Set signature of selection…**, and type it. The selection, from its nearest bar line to the bar line of the new signature nearest its end and at least a bar long, takes that signature; the signature from just before the selection comes back at its end (the opening signature if the selection starts at tick zero). Changes inside it go; a change already at its end stays, and so does every change after it. If applying the signature would move or replace a signature marker outside the selection, the edit is refused. From the start of the song it opens only this arrangement in that signature: patterns and the other arrangements keep theirs. One step to undo |
| Add a tempo change | Right-click the lane, **Add tempo change here**: a point on the tempo clip's curve, on the beat you clicked |
| Draw the tempo curve | Right-click the lane, **Edit tempo curve…**: the tempo clip opens in the [automation editor](automation.md) |

From a signature change on, the ruler numbers the bars of the new signature, the grid shows its
beats, clips snap to them, the transport counts in them and the metronome clicks them (and counts
in a bar of the signature at the playhead).

- A signature has 1 to 32 beats of a whole, half, quarter, eighth, sixteenth or thirty-second note.
- A change always lies on a bar line. When you move, change or delete one, or change the project's
  signature, the bars after it are other bars: each later change stays where it is if that is
  still a bar line, and else moves on to the next one.
- With no tempo clip in the playlist, the first tempo change makes one over the whole song, on the
  first unlocked track that plays (neither it nor its track group is muted; a soloed track plays even when its group is muted) and has no clips, else the first unlocked track
  that plays, else the first unlocked track with no clips, else the first unlocked track. A tempo change past the end of the tempo clip is refused: lengthen the clip first.
- A new tempo point is joined to the one before it by a straight line. For a sudden change, give
  the point before it the mode **Hold** in the automation editor.
- **Patterns are written in the project's own signature**, wherever their clips lie. The channel
  rack's beats and the piano roll's bars follow that signature, not the changes along the song.
- With the lane hidden, a signature change shows in the marker lane as a marker named after it.
- Cutting, deleting or inserting time moves the signature changes after it like the markers they
  are; one that lands inside a bar moves on to the next bar line.
- When the time you cut or delete takes a signature change with it, the bars after it keep their
  signature (a change on the cut's end is that signature, and none is added when it is the one
  the cut started in): it starts again on the bar line the cut started in (replacing a change already
  there), or on the next one when a clip before the cut lies in that bar and none after it does
  before that bar line. Each later change that no longer lands on a bar line of the signature
  before it goes back to the bar line before it, not on to the next, unless that would move part
  of a clip into its signature and the next bar line would not; one that still lands on a bar line
  of the bars before the cut keeps its tick, and the kept signature is dropped, when no clip after
  the cut lies before it.

## Time selection

<kbd>Ctrl</kbd>+<kbd>Enter</kbd> (<kbd>Cmd</kbd>+<kbd>Return</kbd> on macOS) over the playlist
selects the time from the earliest start of the selected clips to the latest end; with no clips
selected, it selects the stretch in view. The clips, the zoom and the loop region stay as they are.

Right-click the selected stretch of the ruler.

![The menu of a time selection](images/playlist-time-menu.png)

| Item | What it does |
|---|---|
| Cut, Copy | Takes everything in the stretch, on every track. Cut closes the gap. Clips across its edges are cut there |
| Paste | Inserts what was copied at the start of the selection; what follows moves later |
| Delete | Removes the stretch and closes the gap |
| Insert silence | Opens a gap as long as the selection; clips across its start are cut there |
| Insert time | Opens the same gap, but only the clips from its start on move later; a clip across its start stays whole |
| Loop | Makes the selection the loop region |
| Add markers | Adds a time marker at its start and one at its end, in one step to undo |
| Select clips | Selects the clips inside it |
| Zoom | Zooms to it |
| Deselect | |

## From the keyboard

With the keyboard on the grid, the cursor marks one snap step on one track. Use the arrows to
move it, <kbd>Ctrl</kbd>+<kbd>←</kbd> or <kbd>Ctrl</kbd>+<kbd>→</kbd> to move by a bar, and
<kbd>Shift</kbd>+arrows to select clips.

Use <kbd>Page Up</kbd> or <kbd>Page Down</kbd> to move a page of tracks at a time.
<kbd>Home</kbd> and <kbd>End</kbd> take you to the first and last tracks. These keys keep the
same song position and skip group headers and tracks in folded groups.

The editing keys work on the selection or, if nothing is selected, the clip under the cursor.

1. <kbd>Enter</kbd> (or <kbd>Insert</kbd>) places the selected pattern (or the automation clip
   picked in the list) at the cursor; on a clip, it selects it instead.
2. <kbd>Alt</kbd>+<kbd>←</kbd> <kbd>→</kbd> move it a snap step, <kbd>Alt</kbd>+<kbd>↑</kbd>
   <kbd>↓</kbd> a track, and the cursor goes along.
3. <kbd>+</kbd> and <kbd>−</kbd> move its end a snap step later or earlier; <kbd>Alt</kbd>+<kbd>+</kbd>
   and <kbd>Alt</kbd>+<kbd>−</kbd> its start, as a drag of its left edge does: what it plays stays
   where it is. Trimming the clip under the cursor keeps the cursor on it, so the next press
   trims the same clip. A start goes no earlier than the start of the song.
4. <kbd>Delete</kbd> (or <kbd>Backspace</kbd>) removes it.

With <kbd>Ctrl</kbd> held as well, a horizontal move or a trim goes one bar in the time signature at the cursor. Each press is one step to undo.
These are commands (`playlist.cursorPlace`, `playlist.cursorEarlier`, `playlist.cursorStartLater`
and the rest, in the [generated table](_generated/shortcuts.md)), so **Options ▸ Keyboard
shortcuts** can give them other keys. Their keys work on the grid only, so they may be keys that do
something else elsewhere (<kbd>Alt</kbd>+<kbd>←</kbd> jumps to a marker off the grid). The full
table is under [Keyboard and screen readers](interface.md#keyboard-and-screen-readers).

## Known limits

- A group holds tracks only, not other groups, and has no solo and no mixer track of its own.
- The playlist's cursor steps over a group's header row and a folded group's tracks. In the track
  headers a group's header row is a row of their arrow-key grid (fold arrow, name, mute light, all
  in the headers' one Tab stop), and the arrows step over its tracks while it is folded, bringing
  the next row shown into sight.
- A clip cut inside one of its fades (split, slice, chop, a cut of time) shares the fade between
  the two parts: the part that keeps the clip's end keeps the whole fade and stops where the fade
  had got to, and the other part fades over what was left of it, to or from silence. So the level
  dips at the cut instead of running on; drag the fade handles of the two parts to taste.
- A reversed audio clip plays its sample from the end of its length back to its start, and when
  the sample (or its sampler's region) is shorter than the clip, falls silent before the clip ends.
  Each part of a cut plays what the clip played there. A cut inside the sound of such a clip
  leaves the part after the cut as two clips: one that plays the rest of the sound and a silent one
  that keeps the clip's length, so a slice there makes three clips instead of two. A cut of an
  ordinary clip, or of a reversed one that sounds all the way through, still makes two.
- A reversed audio clip whose sampler loop it reaches goes round that loop for the rest of its
  length. No part of it could start where it is in the loop, so a slice, split or cut of time
  through it is refused and the clip is left as it is, as is a cut where automation would have the
  part after it go round a loop. The same goes for one whose sampler moves
  its pitch as it plays (a pitch envelope, or an LFO on the pitch, as set or as automation sets
  it where the clip starts or where a part after the cut would start): each part would start that
  movement over and play another stretch of the sample. Turn the loop, or the envelope and the
  pitch LFO, off or play the clip forwards to cut it; time edits that only move it still work.
  A cut is also refused where automation would have a part sound where the clip is silent. Each
  part is checked with the automation as the cut leaves it, so a curve cut with the clip counts
  from where its own part starts. Time edits (insert space, delete or cut time, paste time) are
  checked the same way, where the edit leaves each part (paste time with what it pasted); a part
  the edit takes out is not checked, and copy time checks only the parts it copies, with the automation it copies with them. A refused
  edit changes nothing, the clipboard included.
  Once its start is trimmed it remembers what it was trimmed from, and can be cut anywhere unless
  its sampler moves its pitch: each cut makes two parts, also where it goes round its loop or
  falls silent.
- From the keyboard a clip is placed, selected, moved, trimmed at either end and removed; fades,
  gain, stretch and the points of an automation clip are the pointer's (or the clip menu's and the
  automation editor's).
- A frozen clip stops at the end of the track's last clip unless the command is given a `tail`
  (`playlist.freezeTrack`); the track menu freezes without one.
- Moving or deleting a frozen clip does not move or delete the hidden clips behind it.
- A stretched clip does not follow a tempo automation clip: it keeps the length it has at the
  project tempo.
- Each change of a clip's stretch rounds its start in the sample and its fades to a tick.
- Chop and Strip silence do not count in the sampler's own pitch or tempo-following stretch.
- Crossfades, stretch and pitch were checked by measuring rendered audio, not by ear.
- Automation clips are not consolidated; the automation that plays over the stretch is in the audio.
- Automation clips are covered in [Automation](automation.md).
- A new marker is named "Marker 1", "Marker 2" and so on.
- If the song wraps round by itself past its last loop marker, the first loop marker takes effect
  again only after the next edit or transport command.
