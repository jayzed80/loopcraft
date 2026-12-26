# Tools

What you can do here: have LoopCraft write a riff or a chord progression for you, build a control
surface of your own, jump to anything with a picker, watch the load on the audio engine, and run the
housekeeping macros.

## Riff machine

**Tools ▸ Riff machine** writes a part for the selected channel into the selected pattern. It
replaces the channel's notes in that pattern.

![The Riff machine: progression and chord settings at the left, arpeggio, mirror, levels and length at the right](images/riff-machine.png)

The window previews as you go: every change is written to the pattern at once, so you can leave it
playing and listen. **Accept** keeps the riff as one undo step; **Cancel** puts back what was there.

| Section | Settings |
|---|---|
| Progression | Key, scale, a preset progression or your own as scale degrees ("1 5 6 4") |
| Chords | Voicing (triad, seventh, open, power), inversion, octave, bars per chord, velocity |
| Arpeggio | Off, up, down, up-down or random; range in octaves; step length; gate |
| Mirror | Flip in time, flip in pitch |
| Levels | An accent every second, third, fourth or eighth step; randomised velocity |
| Fit | Length in bars |

Each **Throw dice** button picks its section at random.

## Chord progression

**Tools ▸ Chord progression tool** is the top half of the riff machine on its own: key, scale,
progression, voicing, inversion, octave, bars per chord and velocity. **Write** replaces the
channel's notes in the pattern with block chords.

![The Chord progression tool](images/chord-progression.png)

## Control creator

**Tools ▸ Control creator** opens your own control surface: knobs, sliders and buttons that you
add, name and link to the parameters you want at hand, all in one window. The surface is saved with
the project.

1. Click **Add knob**, **Add slider** or **Add button**. A new control is named after its kind
   ("Knob 1") and is linked to nothing yet: it reads *Not linked* and does not move.
2. Move the parameter you want it to drive (a channel's volume, an instrument or effect knob, a
   send, the tempo, an effect slot's on/off switch in the mixer…), then right-click the control and choose **Link to …**, which names that last
   tweaked parameter. The control now shows where the parameter stands, and the line under its name
   says what it moves.
3. Drag a knob up and down, or drag or click in a slider's slot: the parameter follows across its
   whole range. A button switches its parameter between the bottom and the top of its range, which
   turns an effect slot on and off or a volume all the way up and down. With the keyboard on a
   knob or slider, the arrow keys move it; on a parameter of choices (a drum's kind, a mode) each
   press goes to the next choice.

The right-click menu also **Unlink**s the control, **Rename…**s it, makes it a knob, slider or
button, and **Remove**s it. Each of these, and each move, is an undo step (a drag is one step).

Moving a control counts as tweaking its parameter, so the rest of LoopCraft's linking follows it:
**Tools ▸ Last tweaked** names it, **Add ▸ Automation for last tweaked parameter** makes a curve for
it. With **Options ▸ Multilink to controllers** on, move a hardware knob to link it to the parameter.
If **Auto accept** is off, select **Accept** in the Remote control window to confirm the detected
knob, or **Cancel** (or close the window) to stop waiting. See [Automation](automation.md). While automation is being
recorded, a control's moves are written to the curve.

When what a control moves goes away (its channel is deleted, its effect removed), the control
stays on the surface, linked to nothing, ready to be linked again. When a mixer track or effect
moves, the link moves with it.

Agents and scripts build the same surface with `surface.add`, `surface.set`, `surface.link`,
`surface.unlink`, `surface.remove` and `surface.move`; the surface is `project.surface` in
`engine.inspect`.

## Pickers

- **Plugin picker** (<kbd>F8</kbd>, also in the Add menu): every instrument and effect on one sheet.
  Type to search. Click an instrument to add it as a channel; <kbd>Enter</kbd> takes the first one
  listed. <kbd>Esc</kbd> closes it.

  ![The plugin picker listing the instruments and the effects](images/plugin-picker.png)

- **Project picker** (<kbd>Ctrl</kbd>+<kbd>F8</kbd>): the project's patterns, channels and mixer
  tracks. Click one to select it.
- **View ▸ Generators in use** and **Effects in use** list what the project uses and where.
- **Tools ▸ Browser find** (<kbd>Ctrl</kbd>+<kbd>F</kbd>) puts the cursor in the
  [browser](browser.md)'s search field.

## Performance monitor

**View ▸ Plugin performance monitor** shows the audio load and its peak, the voices sounding, the
output's sample rate, two counters that should stay at zero (blocks the engine had to skip because
the interface held it, and allocations on the audio path), and how many effects each mixer track
carries. Point at a read-out and the hint bar says what it measures; a screen reader reads each as
a line ("Voices: 12").

![The performance monitor](images/performance-monitor.png)

## Tap tempo

**View ▸ Tap tempo** (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>T</kbd>), or **Tap tempo** in the tempo
display's right-click menu: each tap counts, and from the second tap on the tempo follows the time
between taps. Taps more than two seconds apart start again.

## Patterns menu

**New pattern**, **Find next empty** (<kbd>F4</kbd>; <kbd>Ctrl</kbd>+<kbd>F4</kbd> without naming),
**Find first empty** (<kbd>Shift</kbd>+<kbd>F4</kbd>), **Insert one**, **Move up**, **Move down**,
**Random color**, **Split by channel** (one new pattern per channel that plays in it), **Clone** (<kbd>Ctrl</kbd>+<kbd>B</kbd>), **Delete**, **Clear**, the
[render commands](files.md#export), **Set time signature** (typed as "3/4"), **Select in playlist**
and **Open in project browser**.

## Macros and housekeeping

| Tools menu | What it does |
|---|---|
| Stop sound (<kbd>Ctrl</kbd>+<kbd>H</kbd>) | Silences everything that is ringing |
| Reset empty playlist tracks | Resets the tracks that hold no clips |
| Select unused channels | Selects the channels with no notes and no audio clips that are not layered under one with notes |
| Purge unused audio clips | Removes the audio channels no clip uses |
| Macros ▸ Prepare for performance mode | Sets every clip to loop, moves clip starts to the nearest bar line and opens performance mode: see [Performance mode](performance.md) |
| Macros ▸ Prepare for MIDI export | Gets the project ready for a MIDI file and reports what it changed |
| Macros ▸ Switch smart disable for all plugins | Sets smart disable on every effect at once |
| Macros ▸ Lock all playlist tracks to content, Unlock all… | See [Playlist](playlist.md#tracks) |
| Macros ▸ Cancel recording | Throws the running take away |
| Last tweaked | Names the parameter you moved last |

**Tools ▸ Scripts** records macros and runs your scripts, and **View ▸ Script output** shows what
they answered under a prompt that runs a command as you type it: see
[Scripts and macros](scripts.md).

**Options ▸ Debugging log** lists the commands that ran and whether they succeeded.
**Help ▸ Diagnostics** reports the version, the system, the audio state and the user data folder.

## Known limits

- The riff machine and the chord tool write to one channel and replace its notes in the pattern.
- The pickers do not search your sound folders; the browser does.
- The effects in the plugin picker were not tried for this manual, only the instruments.
- Your own macros are scripts (Tools ▸ Scripts); give one a key in Options ▸ Keyboard shortcuts.
- The control creator lays its controls out in rows in the order you add them; they cannot be
  dragged to other places, resized or restyled, and a control drives one parameter.
