# Channel rack

What you can do here: program drums and simple parts on a step grid, set each step's velocity, pan,
pitch and timing, manage the channels (instruments) of the project, and set how each channel plays
its notes.

Open it with <kbd>F6</kbd>.

![The channel rack with the demo song's nine channels and the Drums pattern](images/channel-rack.png)

## A row

Each row is a channel: one instrument. From left to right:

| Control | What it does |
|---|---|
| Light | Mute. Right-click to solo; right-click again to bring the others back |
| First knob | Pan |
| Second knob | Volume |
| Number box | The mixer track the channel plays into. Drag up or down, or turn the wheel over it. Hold <kbd>Shift</kbd> as you drag for finer control. **—** is the master |
| Name | Click to open the instrument's window. Drag up or down to move the row. Right-click for the menu |
| Thin bar | Selects the channel |
| Small light in the name | Lit while the channel plays: its own notes, the steps of its arpeggio, its echoes, and the notes of a channel it is [layered](#layers) under. It fades out rather than snapping off |
| Steps | Sixteen steps a bar in 4/4 |

## Steps

- Click a step to switch it on, click it again to switch it off.
- Drag across steps to switch on a run of them; drag with the right button to switch them off.
- A step is a note a sixteenth long on the channel's root key, so the rack and the
  [piano roll](piano-roll.md) show the same notes. A channel whose notes are longer or on other
  keys shows a miniature of them instead of steps; click it to edit them in the piano roll.
- The **Swing** knob under the rows delays every second step.
- From the keyboard a row's steps are one <kbd>Tab</kbd> stop: <kbd>←</kbd> <kbd>→</kbd> go a step,
  <kbd>Ctrl</kbd>+<kbd>←</kbd> <kbd>→</kbd> a beat, <kbd>Home</kbd> and <kbd>End</kbd> to the row's
  ends, <kbd>↑</kbd> <kbd>↓</kbd> to the same step of the row above or below, and <kbd>Space</kbd>
  or <kbd>Enter</kbd> switches the step. See [Keyboard and screen readers](interface.md#keyboard-and-screen-readers).

## Graph editor

Select a channel and click **Graph editor**. A bar appears under each lit step. Click in a bar, or
drag across the bars, to set the value. The box at the left chooses what the bars edit: **Velocity**,
**Pan**, **Pitch** (semitones from the root key) or **Shift** (how late in the step the note plays).
From the keyboard each bar is a slider: <kbd>↑</kbd> <kbd>↓</kbd> change it (a semitone or a tick
at a time for Pitch and Shift), as they turn a knob.

![The graph editor open under the rows, showing the velocity of the selected channel's steps](images/channel-rack-graph.png)

## Managing patterns

The **Patterns** menu works on the selected pattern. The same commands are in the pattern
selector's list in the toolbar: click the pattern name, then right-click a pattern.

![The right-click menu of a pattern in the pattern selector's list](images/pattern-menu.png)

| Item | What it does |
|---|---|
| Rename… | Asks for a new name (<kbd>F2</kbd> for the selected pattern) |
| Color… | Picks the colour of the pattern in the list and of its playlist clips |
| Clone | Makes a copy at the end of the list (<kbd>Ctrl</kbd>+<kbd>B</kbd>) |
| Move up, Move down | Moves it one place. Dragging a pattern in the list moves it to any place |
| Merge with next | Adds the next pattern's notes to this one and removes the next. Notes in the same place are both kept. Clips of the removed pattern play the merged one |
| Split by channel | Makes one new pattern for each channel that has notes. The original and the playlist stay as they are |
| Delete | Removes the pattern and its playlist clips. A project always keeps one pattern |

When you merge a fixed-length pattern with an **Auto** pattern, the longer loop wins.
If the **Auto** loop is longer than 64 bars, hidden notes in the fixed-length pattern
that extend past that loop prevent the merge. For example, a one-bar pattern merges
with a 65-bar loop, but a hidden note in bar 66 leaves both patterns unchanged.

The Patterns menu also has:

- **Find first empty** (<kbd>Shift</kbd>+<kbd>F4</kbd>): selects the first pattern without notes,
  or makes one.
- **Find next empty** (<kbd>F4</kbd>): selects the next pattern without notes after the selected
  one, or makes one, and asks for its name. <kbd>Ctrl</kbd>+<kbd>F4</kbd> does the same without
  asking.
- **Delete unused**: removes every pattern that has no notes and no playlist clip.

Playlist clips follow their pattern when patterns move or go, and all of this can be undone.

## Pattern length

The box beside **+** shows the pattern's length. Click it for the next of auto, 1, 2, 4 and 8 bars;
right-click to choose. **Auto** follows the notes. Longer patterns scroll sideways.

## The row menu

Right-click a channel's name.

![The right-click menu of a channel](images/channel-rack-menu.png)

| Item | What it does |
|---|---|
| Rename…, Color… | The name and the colour of the row |
| Move to group | Files the channel into a group, or makes a new one |
| Receive notes from | Binds the channel to a MIDI keyboard (an input switched on in Settings ▸ MIDI), on all its MIDI channels or one of them: that keyboard then plays and records this channel whichever row is selected. **Selected channel** undoes it. Matching rows play together. Notes with no matching assignment play the selected channel. `record.key` with `source` `midi`, its `port` and `midiChannel`, and no `channel` follows the same assignment. Saved with the project |
| Piano roll | Opens the channel's notes |
| Fill each 2 steps, Fill each 4 steps | Replaces the steps of the first bar with every second or fourth step; longer notes stay |
| Rotate left, Rotate right | Moves the steps round by one; the bar wraps |
| Randomize | Replaces the steps of the first bar with a random pattern; longer notes stay |
| Copy steps, Paste steps | Carries one row's steps to another |
| Clear steps | Removes the steps and keeps longer notes |
| Clear notes in this pattern | Removes everything the channel plays in this pattern |
| Layer selected channels under this one, Clear layer | See [Layers](#layers) |
| Route to free mixer track | Gives the channel a mixer track nothing else uses |
| Move up, Move down, Clone, Delete | Act on the channel, or on the selection |
| Sort by name, Sort by mixer track | Reorders the whole rack: alphabetically (channels of the same name by mixer track), or by mixer track (channels on the same track keep their order). Only the rows move; each channel keeps its sound, notes and mixer track. One undo puts the old order back |
| Save state…, Load state… | Writes the channel's sound to a `.loopchan` file, or takes one over: the instrument, the [channel settings](#channel-settings), level, pan, pitch, name and colour. The channel keeps its notes, its mixer track, its group and its layer |

## Selecting several channels

Click the thin bar beside a name to select that channel. <kbd>Ctrl</kbd>+click adds or removes one;
<kbd>Shift</kbd>+click selects up to the row you click. With several selected, mute, colour, group,
route, move, clone and delete act on all of them.

## Groups

**Move to group ▸ New group…** in the row menu names a group and puts the selected channels in it.
The box above the rows then shows **All**, **Unsorted** or one group at a time. Selected channels it
hides are left alone until they show again; when a delete leaves no selected channel on show, the
box goes back to **All**.

## Adding channels

**+** under the rows lists the instruments; so does the **Add** menu. You can also drag an
instrument or a sound from the [browser](browser.md) onto the rack.

## Channel settings

Every instrument window has a **CHANNEL** bar. Click it to show the settings every channel has,
whatever its instrument.

![The channel settings strip in a Drum Synth window](images/channel-settings.png)

Drag a knob to change it; click a box for its next choice, right-click for the previous one.

| Setting | What it does |
|---|---|
| Max poly | The most notes that sound at once. 0 is no limit |
| Mono, Porta ms | One note at a time, and how long it glides to the next |
| Cut, Cut by | Cut groups: a note of a channel in group *n* silences the channels cut by *n*. Give an open hat **Cut by 1** and the closed hat **Cut 1** and the closed hat chokes the open one |
| Arp, Arp range, Arp rate, Arp gate, Arp repeat | Arpeggiator: direction (off, up, down, up-down, random), octaves, speed, how much of each step sounds, repeats of each note |
| Echoes, Echo time, Echo feed, Echo pitch, Ping-pong | Repeats of each note: how many, how far apart, how fast they fade, a pitch step per echo and how far they swing from side to side |
| Swing mix | How much of the project's swing this channel takes |
| Shift ms | Plays the channel early or late |
| Length | Scales the length of every note |
| Transpose, Fine | Semitones and cents |
| Vel > vol | How much velocity changes loudness |
| Key low, Key high | The keys the channel answers to |
| Fixed vel | Plays every note at this velocity. 0 is off |

## Layers

A channel can play other channels with every note it gets. Select the channels to be played, then
right-click the channel that should play them and choose **Layer selected channels under this one**.
Its CHANNEL bar then reads **Layer:** and the names. **Clear layer** undoes it.

## Known limits

- The step grid is sixteenths only.
- Randomize takes no settings from the menu.
- The channel settings were checked by setting them and reading them back, not by ear.
