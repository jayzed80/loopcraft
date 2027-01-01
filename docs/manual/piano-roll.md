# Piano roll

What you can do here: write and edit the notes of one channel in one pattern, with six tools, chord
stamps, a scale to snap to, a menu of note tools and a lane for velocity, pan, fine pitch and the filter.

Open it with <kbd>F7</kbd>, with **Piano roll** in a channel's menu in the rack, or by clicking a
channel's note miniature. It edits the selected channel in the selected pattern.

![The piano roll with the demo song's lead melody: keys at the left, notes on the grid, velocity stems underneath](images/piano-roll.png)

## The bar above the grid

| Control | What it does |
|---|---|
| Six tool buttons | Draw, paint, delete, mute, select, slice |
| **Slide**, **Porta** | The notes the draw and paint tools lay down are slide notes, or portamento notes (see [Portamento notes](#portamento-notes)). One at a time; with both off they lay down plain notes |
| Color swatch | The current note color (see [Note colors](#note-colors)): the notes drawn, painted and stamped take it. Click for the next of the 16, right-click for the one before |
| Snap box | The grid notes are drawn and moved on in the piano roll: **Main** (the default) follows the toolbar's snap and shows it, or pick a grid of its own (Line, Step, Beat, Bar, none, Half beat, 1/6 step, 1/4 step, 1/3 step, 1/2 step, 1/6 beat, 1/4 beat or 1/3 beat) that leaves the toolbar and the playlist as they are. The grid draws its lines, and **Line** follows the zoom (quarter steps zoomed right in, steps as the piano roll opens, then beats, bars and runs of bars zoomed out). A new grid, picked or Line's at a new zoom, is the length of the next notes drawn, until you draw or resize a note to another length |
| Channel box | The channel being edited. Pick another without leaving the piano roll |
| Root and scale boxes | The scale tinted on the keys and rows. Click for the next, right-click for the one before |
| **Snap** | Notes drawn and moved land on the tinted scale. Right-click for notes played on a MIDI keyboard or the typing keyboard |
| **Ghosts** and the padlock | Show the pattern's other channels faintly behind the grid. With the padlock off, a click on a ghost note switches to its channel |
| **Stamp** | A chord, or a run up the scale, that the draw tool lays down |
| **View** | Zoom to the pattern or the selection, keyboard range, taller or shorter keys, velocity shading, clear the time selection |
| **Tools** | The note tools |

Choose **View ▸ Keyboard range** to fit 25, 49, 61, 76 or 88 keys to the height of the grid.
The menu shows the lowest and highest notes for each size. Notes outside the range still play.
Choose **Free scrolling** to restore your previous view. Scrolling vertically, changing key height
or moving the keyboard cursor beyond the range also leaves the preset.

## Tools

| Tool | What it does |
|---|---|
| Draw | Click to add a note. Drag a note to move it, drag its right edge to resize it. Right-click a note to delete it; with any tool, drag with the right button to delete every note you pass over |
| Paint | Drag to lay down a run of notes on the snap grid |
| Delete | Click or drag over notes to remove them |
| Mute | Click a note to silence it or bring it back |
| Select | Drag a box around notes; click one to pick it |
| Slice | Click a note to cut it in two. Drag up or down across a chord to cut the notes in the visible pitch rows you cross. The cuts land at the same tick and undo together |

With Draw, Paint or Select, the pointer over a note's right edge turns into a left-right arrow: drag
it to change the note's length. The new length shows see-through, ending on the grid line nearest
the pointer, until you let go. A selected note takes the whole selection with it, every note longer
or shorter by as much, and no note gets shorter than one grid cell (<kbd>Alt</kbd> ignores snap). A
note already shorter than a cell keeps its length when the selection shortens, and gets longer by as
much as the others when it lengthens. Let go on the grid line you began on, or press <kbd>Esc</kbd>, and nothing changes. The whole drag is one
undo step.

With notes selected, a round handle sits on the ruler where the selection ends. Drag it to stretch
or squeeze the selection as a phrase: from the earliest selected start, the gaps between the notes
and their lengths scale together, so the rhythm keeps its shape. The handle ends on the grid line
nearest the pointer (<kbd>Alt</kbd> ignores snap) and the phrase is never shorter than one grid cell.
Let go where you began, or press <kbd>Esc</kbd>, and nothing changes. The whole drag is one undo step.
With the keyboard on the handle (<kbd>Tab</kbd> to it), <kbd>Left</kbd> and <kbd>Right</kbd> move the
phrase's end a grid cell (with <kbd>Ctrl</kbd> a bar), each press an undo step of its own.

Click a key at the left to hear it.

Drag with the middle mouse button to move around the grid. With <kbd>Ctrl</kbd> held, dragging up
makes the keys taller and down shorter; with <kbd>Alt</kbd>, up zooms in time and down zooms out.

## Selection and clipboard

With the Select tool, drag from empty grid space to replace the selection with the notes inside the box.
Dragging a note's body moves it. Dragging its right edge resizes it.
You can also hold <kbd>Ctrl</kbd> and drag to draw a replacement selection box.
Hold <kbd>Ctrl</kbd>+<kbd>Shift</kbd> and drag another box to add its notes to the selection.

With notes selected:

- <kbd>Shift</kbd>+<kbd>Up</kbd> / <kbd>Down</kbd> moves them a semitone,
  <kbd>Ctrl</kbd>+<kbd>Up</kbd> / <kbd>Down</kbd> an octave.
- <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>Left</kbd> / <kbd>Right</kbd> rotates them a snap step
  through the pattern's length: a note pushed past the end comes back in at the start, with its
  pitch and length, and a note past a length you set stays where it is. With no notes selected it rotates those in the time selection (which then
  become the selection), or else every note. Rotating the other way puts them back. The same keys
  rotate with the keyboard on the grid.
- <kbd>Ctrl</kbd>+<kbd>C</kbd>, <kbd>Ctrl</kbd>+<kbd>X</kbd>, <kbd>Ctrl</kbd>+<kbd>V</kbd> copy, cut and
  paste. Paste places the notes, selected, at the start of the first bar visible in the grid, so
  scroll to where the copy should go before pasting. With the piano roll out of sight
  (minimised, behind another tab or covered by another window), they go back where they were
  copied from.
- <kbd>Ctrl</kbd>+<kbd>D</kbd> duplicates the selected notes, or all notes in the current channel
  and pattern if none are selected. Drag along the ruler to set the repeat interval. Each copy moves
  forward by the width of that range, even when its source note is outside it. Choose **View ▸ Clear
  the time selection** to use the span of the copied phrase again, rounded up to the next step if needed.
  With the piano roll out of sight, the copies also use that span.
- <kbd>Delete</kbd> removes them.
- <kbd>Ctrl</kbd>+<kbd>A</kbd> selects all, <kbd>Ctrl</kbd>+<kbd>I</kbd> inverts the selection.

Undo clears the selection.

## Time selection

Drag along the ruler to select a stretch of time. The note tools and Select all then act on the
notes inside it. **View ▸ Clear the time selection** removes it. A click on the ruler places the
step-edit cursor (see [Recording](recording.md)); the flag on the ruler marks the pattern's end.

**Tools ▸ Time selection from the selected notes** fits the ruler from the earliest selected
note's start to the latest selected note's end. The notes stay selected and the zoom stays the
same. With no notes selected, the ruler keeps its current range.

Press <kbd>Ctrl</kbd>+<kbd>Enter</kbd> with the pointer over the piano roll, or choose another
binding in Keyboard Shortcuts. Over the roll, that binding takes precedence over other shortcuts,
except that a focused playlist marker keeps <kbd>Ctrl</kbd>+<kbd>Enter</kbd> to select its section.
For automation, use `pianoRoll.timeOfNotes` with the note `indexes`.

With a stretch selected on the ruler, open **Tools** and choose a time edit.

- **Insert space** opens a gap as long as the selection. Notes starting at or after its left edge
  move later. A note held across that edge keeps its length.
- **Slice and insert space** also cuts each note held across the left edge and moves its tail
  past the gap. The gap stays selected.
- **Delete space** removes the selected time. Notes inside it disappear, notes crossing an edge
  lose the part inside, and later notes move earlier to close the gap.

Each edit affects only the displayed channel and takes one undo step. For automation, use
`pianoRoll.insertSpace` (with `slice: true` to cut held notes) or `pianoRoll.deleteSpace`.

## Stamps and scales

Choose a chord from **Stamp**, and the draw tool lays the whole chord down from the key you click.
The outline under the pointer shows what a click will add. **Scale** in the same list lays a run up
the tinted scale.

Pick a root and a scale and its notes are tinted on the keys and across the grid. With **Snap** on,
notes you draw or move land on the scale.

Right-click **Snap** to turn on **MIDI input**, **Typing keyboard**, or both. A key off the scale
played on that input sounds and records as the nearest note of the scale. Each input has its own
setting, independent of **Snap**. Letting a key go ends the note it started, even after you change
the scale. To set this up through automation, run `piano.scale {"scale":"major","root":0,"midi":true,"typing":false}`.
Send `record.key` with `source` set to `midi` or `typing`. For MIDI, use the same `port`,
`midiChannel` (0–15), and original `key` for the press and release.

![A C major scale tinted on the grid, a time selection on the ruler, and the outline of a major chord stamp under the pointer](images/piano-roll-scale.png)

Scales: major, minor, dorian, phrygian, lydian, mixolydian, harmonic minor, major and minor
pentatonic, blues.

## The Tools menu

Note editing tools act on the selected notes. With no notes selected, they use the time selection.
With neither selection active, they edit every note.

![The Tools menu of the piano roll](images/piano-roll-tools.png)

| Item | What it does |
|---|---|
| Export score as MIDI… | Saves the whole displayed channel in the current pattern, including its leading rest and notes outside the selection or time range |
| Quantize (<kbd>Ctrl</kbd>+<kbd>Q</kbd>) | Moves note starts onto the grid |
| Legato (<kbd>Ctrl</kbd>+<kbd>L</kbd>) | Stretches each note to the next |
| Chop (<kbd>Ctrl</kbd>+<kbd>U</kbd>) | Cuts long notes into repeated short ones |
| Glue | Joins touching notes of one key |
| Chord | Builds a chord on each note: major, minor, diminished, augmented, sus2, sus4, major 7, minor 7, dominant 7, power |
| Flip | Mirrors the notes in time or in pitch |
| Limit to scale | Moves notes onto the tinted scale |
| Quantize…, Staccato…, Arpeggiate…, Strum…, Chop…, Thin out…, Randomize… (<kbd>Alt</kbd>+<kbd>R</kbd>), Humanize…, Scale levels…, LFO… | The same kind of tool with a dialog for its settings. Quantize's Lengths choice says what happens to each note's length as its start moves: Keep length, Keep end (the note still ends where it did), Snap length (to whole grid steps) or Snap end (onto the grid). Its Tolerance moves only notes that start at most that many ticks from their grid line, and Strength says how far they go. Chop's Align to choice says where the cuts fall: Note restarts the grid at each note's start, Score cuts on the score's grid lines (so a short note that crosses one is cut too) |
| Mute or unmute, Slide on or off, Portamento on or off | Per-note switches. A slide note glides the note it overlaps to its pitch; a portamento note glides in from the note before it |
| Change color (<kbd>Alt</kbd>+<kbd>C</kbd>) | Gives the notes the current note color (see [Note colors](#note-colors)) |
| Transpose, Length…, Fine pitch… | Semitones, a fixed length in ticks, cents |
| Properties… | The note properties dialog |
| Select all, Invert selection | |
| Select by color (<kbd>Shift</kbd>+<kbd>C</kbd>) | Selects the notes in the current note color |
| Select stacked duplicates | Selects the extra notes of exact stacks (same key, start and length), leaving one of each stack unselected, so <kbd>Delete</kbd> removes the extras |

A dialog shows the tool's settings with small buttons to step each value, says what it will act on,
and has **Apply** (<kbd>Enter</kbd>) and **Close** (<kbd>Esc</kbd>). Apply is one undo step.

**Strum** delays each note of a chord a little more than the one before it. A positive amount
plays the chord from low to high, a negative amount from high to low. With **Alternate** on,
each chord goes the other way from the chord before it. Single notes are not chords, so they keep
their timing and do not change the direction.

![The Arpeggiate dialog](images/piano-roll-dialog.png)

## Note properties

Double-click or <kbd>Alt</kbd>+click a note, or choose **Tools ▸ Properties…**, for its velocity, pan, fine pitch in
cents, filter cutoff and resonance, release, start and length in ticks, and its mute, slide and portamento switches. With several notes selected the
dialog changes them all by the amounts you set.

The dialog keeps to the notes it was opened on: **Apply** changes those, on their channel, even if you
select other notes or another channel while it is open. Any edit to the project while it is open
closes it without changing anything: a note moved, resized, added or deleted (any of them), the rack
steps filled, a mixer or channel setting changed, **Undo** or **Redo**. Open it again for the new
values. Notes that look the same can't be told apart, so after an edit the note in its place could be
another one, even when everything looks as it was.

A note's **Filter cutoff** and **Resonance** run from -1 to 1 and are added to the instrument's own
cutoff and resonance knobs as the note starts: -0.5 closes the filter half the knob's travel for that
note alone, 0 leaves it as the knob is. They work on the instruments with a filter (Sampler with its
filter on, Triple Osc, Bass Line, SuperSaw, Wavetable); every other instrument ignores them.

A note's **Release** runs from -1 to 1 too, and sets how long the note takes to die away once it
ends: 1 makes the instrument's release four times as long for that note alone, -1 a quarter as long,
and 0 leaves it as the instrument has it. It works on the instruments with a release stage (the
Sampler with one shot off, Triple Osc, Wavetable and the other synths, the SoundFont Player); the
drum synths and installed plugins ignore it.

![The note properties dialog for one note](images/piano-roll-properties.png)

## Portamento notes

A portamento note starts at the pitch of the note its channel played before it and glides to its
own pitch, on any channel, mono or not, whether that note still sounds or has ended. The glide
takes the channel's **Porta ms** (see [Channel rack](channel-rack.md)); at 0 a portamento note plays
as any other. The notes of a chord all glide in from the note before the chord, and in an arpeggio
only the steps of the flagged notes glide. Starting the song again, or moving the playhead, starts
afresh: the first portamento note then has nothing to glide from. A slide note is another thing:
it starts no sound and bends the notes already sounding. A slide that starts while a portamento
note is still gliding takes over from where the glide has got to.

Flag notes with **Porta** on the bar above the grid as you draw them, with **Tools ▸ Portamento on
or off**, or in the note properties dialog. A portamento note carries a tab in the corner it starts
at. The flag goes with the note through copy, paste, the note tools and undo.

## Note colors

Every note belongs to one of 16 color groups. Groups keep notes apart that overlap or share a
range, a bass line and a chord part, say, so you can select and edit one of them alone. Color 1,
the one every note starts in, shows the channel's own color; colors 2 to 16 have colors of their
own. Colors only group notes: they don't change the sound.

- Pick the current color with the swatch on the bar above the grid. The notes you draw, paint,
  stamp or write from the keyboard take it.
- **Tools ▸ Change color** (<kbd>Alt</kbd>+<kbd>C</kbd>) gives the selected notes the current
  color, as one undo step. With no notes selected it changes the notes in the time selection, and
  with neither, every note.
- **Tools ▸ Select by color** (<kbd>Shift</kbd>+<kbd>C</kbd>) selects the notes in the current
  color.

Both shortcuts work with the pointer over the piano roll, and you can bind them to other keys in
**Options ▸ Keyboard shortcuts**. A note keeps its color through copy, paste, duplicate, the note tools, undo,
and saving and opening the project; projects saved before note colors open with every note in
color 1. Scripts give colors as 0 to 15 (`note.color`, `note.selectColor`, and `color` on
`note.add`).

## The event lane

The strip under the grid shows one stem per note. Drag a stem's handle up or down. To give several
notes one value, hold Shift, press at that height and drag across them: every stem the pointer
crosses takes the value where you pressed, and one undo puts them all back. The button at the
strip's left chooses what the stems show (**Velocity**, **Pan**, **Fine pitch**, **Filter cutoff**,
**Resonance** or **Release**) and offers **LFO…** and
**Scale levels…** to shape them across many notes.

Notes are shaded by velocity; **View ▸ Velocity shading** switches that off.

## From the browser

Drag a MIDI file or a pattern out of the [browser](browser.md) onto the grid. A line marks the snap
line at or before the pointer (hold <kbd>Alt</kbd> to place freely), and the notes go into the
pattern shown, for the channel shown, starting there:

- **A MIDI file:** its notes. A file that splits into more than one import part (by default one
  part per MIDI channel for a format 0 file, one per track for the other formats) opens the
  [import dialog](files.md) set to **Into pattern**, to take one part or all of them and to choose
  its MIDI channels, as does a file of one part that plays on more than one MIDI channel; a file
  of one part on one MIDI channel goes straight in.
- **A pattern:** the notes that pattern holds for the channel shown, its start on the line. A
  pattern with no notes for the channel cannot be dropped.

Anything else shows no drop. Each drop is one step to undo.

## From the keyboard

With the keyboard on the grid (<kbd>Tab</kbd> to it, or <kbd>Ctrl</kbd>+<kbd>F6</kbd> to the piano
roll and <kbd>Tab</kbd> on), a cursor a snap step wide stands on one key. The arrows move it
(<kbd>Ctrl</kbd>: a bar, an octave) and <kbd>Shift</kbd>+arrows select. The editing keys act on
the selection, or else on the note under the cursor (where notes on that key overlap, the one that
started last):

| Key | Command | What it does |
|---|---|---|
| <kbd>Insert</kbd> | Add note at cursor (`pianoRoll.addNote`) | Writes a note at the cursor, as long as the last one drawn and in the current note color (a slide or portamento note while Slide or Porta is on), and selects it until the cursor moves |
| <kbd>Enter</kbd> | Select note at cursor (`pianoRoll.selectNote`) | Selects the note under the cursor; where there is none, writes one |
| <kbd>Alt</kbd>+<kbd>←</kbd> <kbd>→</kbd> | Move notes left, right (`pianoRoll.moveLeft`, `pianoRoll.moveRight`) | A snap step earlier or later, the cursor going along; with <kbd>Ctrl</kbd> as well, a bar |
| <kbd>Alt</kbd>+<kbd>↑</kbd> <kbd>↓</kbd> | Move notes up, down (`pianoRoll.moveUp`, `pianoRoll.moveDown`) | A semitone; with <kbd>Ctrl</kbd> as well, an octave |
| <kbd>=</kbd> (or <kbd>+</kbd>) | Lengthen notes (`pianoRoll.lengthen`) | A snap step longer; with no note there, the next note drawn is |
| <kbd>−</kbd> | Shorten notes (`pianoRoll.shorten`) | A snap step shorter, down to one step |
| <kbd>Alt</kbd>+<kbd>=</kbd> (or <kbd>Alt</kbd>+<kbd>+</kbd>) | Lengthen notes at the start (`pianoRoll.startEarlier`) | Moves the note start a snap step earlier while keeping its end fixed |
| <kbd>Alt</kbd>+<kbd>−</kbd> | Shorten notes at the start (`pianoRoll.startLater`) | Moves the note start a snap step later while keeping its end fixed, down to one step |
| <kbd>Delete</kbd> (or <kbd>Backspace</kbd>) | Delete notes at cursor (`pianoRoll.deleteNotes`) | Removes them |

Each is a command of its own, an undo step each, and can be rebound in **Options ▸ Keyboard
shortcuts** (the second keys in brackets work while the command keeps its own key). These keys
are the grid's: they run only while it has the keyboard, and a key given to one of them is taken
from no command elsewhere. <kbd>Tab</kbd>, <kbd>Shift</kbd>+<kbd>Tab</kbd> and <kbd>Esc</kbd>
cannot be given to them: they take the keyboard off the grid. A key given to one of them that
was another's second key (a move with <kbd>Ctrl</kbd>, <kbd>+</kbd>, <kbd>Backspace</kbd>) runs
the new command there from then on, and the shortcut editor says so. (In the editor, bare
<kbd>Backspace</kbd> and <kbd>Delete</kbd> clear the shortcut being edited, as for every command:
to give one of them to another grid command, run the `options.shortcut` command from a script,
the command line or an agent, with `{"command": "pianoRoll.shorten", "shortcut": "Backspace"}`;
see [Agents](agents.md).) A move that would take a
note off the grid moves none of them. What
each key did is said with the cursor's place ("Note added. C5, bar 1 beat 1, on a note 2 steps
long"), so a screen reader speaks it. The rest is under
[Keyboard and screen readers](interface.md#keyboard-and-screen-readers).

## Known limits

- Times in the dialogs are in ticks: 96 to a quarter note, 24 to a sixteenth.
- The keyboard's cursor writes plain notes: stamps, the scale snap, velocity and the event lane
  are the pointer's.
- Arpeggiate works on chords; on a single note it changes nothing unless **Octaves** is 2 or more,
  which gives it copies an octave up to run through.
- Per-note filter settings, releases and portamento are not written to exported MIDI files.
- Portamento notes glide on the built-in instruments; an installed plugin plays them as plain notes.
