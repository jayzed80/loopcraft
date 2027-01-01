# The interface

What you can do here: find your way around the toolbar, move and float the windows, change the
theme and settings, and give any command your own keyboard shortcut.

![The toolbar: the project panel, transport, tempo, recording switches, song position, output monitor and engine load, undo and quick actions; below them the menus, master volume and pitch, song position slider, typing keyboard and step edit, snap, pattern selector, window buttons and the hint bar](images/toolbar.png)

## Toolbar, left to right

Top row:

- **Project panel**: the file's name over the project's title. The small key at its right end
  names the project.
- **PAT / SONG**: what Play plays, the selected pattern or the playlist (<kbd>L</kbd>).
- **Play**, **Stop**, **Record**. <kbd>Space</kbd> plays and stops.
- Drag **Tempo** up or down, or turn the mouse wheel to change the tempo by 1 BPM per step.
  Hold <kbd>Shift</kbd> for fine control (0.1 BPM per wheel step).
  Right-click for **Tap tempo**, **Half speed**, **Presets** (70–220 BPM), **Halve tempo**,
  **Double tempo**, **Create automation clip** and **Link to controller…**.
  **Half speed** (ticked while on) plays everything at half the tempo while the tempo shown
  and saved stays as it is, so you can record a hard part slowly. Notes land where they belong
  at the real tempo. Audio clips in the playlist keep to the beat by playing an octave lower.
  With audio recording armed in Song mode, the menu shows that half speed is suspended and
  playback runs at full speed. Disarming restores the selected speed. Half speed applies only
  to the current session. Turn it off to hear the take at full speed.
- **Metronome** (<kbd>Ctrl</kbd>+<kbd>M</kbd>), **Start on input**, **Recording precount**,
  **Blend recorded notes** and **Loop record** (lit means on), then **Stop sound**
  (<kbd>Ctrl</kbd>+<kbd>H</kbd>), which silences everything that is ringing. Right-click **Metronome** to choose its sound.
- **Song position** shows bars, steps and ticks (`B:S:T`) or minutes, seconds and centiseconds
  (`M:S:CS`). Click the readout to switch formats, or right-click to choose one. LoopCraft remembers
  the selection after a restart.
- The output monitor: a scope of the output, the master's peaks, and the engine's load: a bar and
  the share of its time the audio thread takes, a graph of the last 15 seconds of it (turning red
  above 80%, where the output comes close to dropping out), the memory LoopCraft holds, and, in
  red, how many dropouts were heard (only once there has been one). Click it for the voices
  sounding, the sample rate and the screen's frame rate; click again for the load. The memory is
  read where the system lets LoopCraft do so without special access (Linux); elsewhere it shows
  **—**.
- **Undo** and **Redo** (<kbd>Ctrl</kbd>+<kbd>Z</kbd>, <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>Z</kbd>).
  **View ▸ Undo history** opens the history in the browser, where a click jumps to any step.
- Quick actions: **Cut**, **Record audio input**, **Help**, **Save**, **Export** (a WAV file),
  and **File settings** (the project's info).

Bottom row:

- **Menus**: File, Edit, Add, Patterns, View, Options, Tools, Help. Every menu, right-click menu
  and drop-down list draws its entries one way: the label, the shortcut in italics at the right,
  a tick before a switch that is on (a dot before the one choice of several that is chosen) and an
  arrow after an entry that opens a submenu.
- **Master volume**, and beside it **Master pitch**: tunes every instrument up to an octave up or
  down, in cents (the hint bar shows how far, `+35 cents`). Drag it while notes ring and they bend
  with it; double-click it to go back to 0. Audio clips keep the pitch they were recorded at.
- **Song position slider**: drag or click to move the playhead along the song (or the pattern).
- **Typing keyboard to piano** and **Step edit**.
- **Snap**: what edits align to. Click for the next of Line, Step, Half beat, Beat, Bar, none, 1/6 step, 1/4 step, 1/3 step, 1/2 step, 1/6 beat, 1/4 beat and 1/3 beat. The playlist and the piano roll draw the lines of the grid it names. **Line** is an adaptive grid that follows the zoom: a step in the piano roll and a beat in the playlist as they open, down to quarter steps zoomed in and up to bars and runs of bars zoomed out. Every bar keeps its line, drawn fainter where it is not a snap line (on a grid of several bars, or in a short bar steps run across), and a grid too dense to draw shows only its lines that fall on Line's.
- **Pattern selector**: the arrows step through the patterns, the name opens the list, **+** makes
  a new pattern. <kbd>F4</kbd> (or **Find next empty** at the top of the list) selects the next
  empty pattern after the selected one, or makes one, and asks for its name; <kbd>Ctrl</kbd>+<kbd>F4</kbd>
  does the same without asking. <kbd>F2</kbd> renames the selected pattern. In the list, drag a
  pattern to another place, or right-click it for its menu: see
  [Managing patterns](channel-rack.md#managing-patterns).
- **Window buttons**: playlist (<kbd>F5</kbd>), piano roll (<kbd>F7</kbd>), channel rack
  (<kbd>F6</kbd>), mixer (<kbd>F9</kbd>), browser (<kbd>Alt</kbd>+<kbd>F8</kbd>) and the plugin
  picker (<kbd>F8</kbd>). Lit means open.
- **Hint bar**: while the pointer is on a control, what that control does; at rest, the time into
  the song.

  ![The hint bar explaining the tempo display while the pointer is on it](images/hint-bar.png)

**View ▸ Toolbars** lists the thirteen toolbar groups; switch off the ones you do not use.

## The welcome window

LoopCraft starts on the Welcome window when it is not given a project to open. **Help ▸ Welcome**
opens it at any time.

| Column | What is in it |
|---|---|
| Start | A new empty project, each starter [template](files.md#templates), and **Open…** |
| Recent | The projects you last opened or saved, newest first. One whose file is gone is dimmed; clicking it takes it off the list |
| Learn | The four [demo songs](files.md#demo-songs), and links to this manual, the Discord and the website |

- Click a line, or move the highlight with the arrow keys and press <kbd>Enter</kbd>.
  <kbd>Esc</kbd> closes the window.
- Anything that replaces the open project asks about unsaved changes first, as the File menu does.
- **Show welcome on start** at the bottom switches it off; **Options ▸ General settings ▸ Welcome
  on start** switches it back on. With **Reopen last project** on, LoopCraft opens that project
  instead and the window stays away.

**Help ▸ About LoopCraft** shows the version, the licence and the project's links. **Copy
diagnostics** puts the version, your system and the state of the audio engine on the clipboard,
for a bug report.

## Windows

The browser sits at the left; drag the splitter at its right edge to make it wider or narrower.
The workspace beside it holds the playlist, the piano roll, the channel rack and the mixer, each a
window of its own. As LoopCraft starts they are **tiled**: the playlist and piano roll share the
left as tabs, and the channel rack sits over the mixer in a column on the right, all following
the size of the app window. Drag the divider between them to resize the column.

- Tiled, the keys at the right of a window's title bar **float** it, **minimise** it to its title
  bar and **close** it; double-click a title bar to **maximise** the window in the workspace, and
  again to put it back. A floating window can be moved anywhere on the desktop (on Wayland it stays
  inside the main LoopCraft window); the same key docks it again.
- Double-click a pattern clip in the playlist, or a pattern in the list beside it, to open that
  pattern in the piano roll, or in the channel rack when the rack can show it as steps (see
  [Playlist](playlist.md#layout)).
- **View ▸ Layout ▸ Tiled** switches to the windows layout and back; the choice is remembered.
  As windows, a window is **maximised** in the workspace (it fills it) or **floats** over it: the
  playlist is maximised and the channel rack floats over it; the mixer and the piano roll open
  maximised.
- Drag a floating window by its title bar, and resize it from its edges and corners. It stays in
  the workspace, and remembers where it was. The channel rack resizes by whole steps and rows.
- Double-click a title bar to maximise the window, and again to let it float where it was.
- The three keys at the right of a title bar **minimise** the window to its title bar (again to
  restore it), **maximise** it or let it float, and **close** it.
- A click anywhere in a window brings it to the front. A window key of the toolbar (or its
  shortcut) shows a hidden window, brings a covered one to the front, and hides the one in front.
- A window's title bar carries its own tools (the playlist's and piano roll's editing tools, the
  channel rack's group filter, swing, pattern length and graph editor), then its title, which says
  what it shows ("Playlist – Arrangement 1 › Pattern 1 ›": the arrangement it shows and the pattern it places).
- **View ▸ Dock all windows** (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>H</kbd>) puts the desk back as
  it starts out in the layout you use (tiled, every window docked; or as windows, the playlist
  maximised and the rack floating), the tool windows and the piano roll closed (<kbd>F7</kbd> opens it again).
- A floating window may hang off the right edge of the workspace, but its title bar always stays
  within reach (at least 100 points of it, and never above the workspace or below its foot), also
  after the app window is made smaller.
- In a narrow app window (it goes down to 1024 by 600) the toolbar keeps the transport, the tempo,
  the menus, snap, the pattern selector and the window buttons. The top row leaves out, in this
  order, the output monitor, the quick actions, undo and redo, the recording switches and the
  song position; the bottom row the song position slider, typing keyboard and step edit, and the
  master volume. The hint bar gets narrower. The piano roll's tools that do not fit its title bar
  go on in a row under it.
- **View ▸ Close all windows** is <kbd>F12</kbd>; plugin windows alone close with
  <kbd>Alt</kbd>+<kbd>F12</kbd>.
- **View ▸ Background** sets how the desk behind the windows is painted (shade, solid or grid) and
  its tone.
- <kbd>Esc</kbd> closes the tool window in front: a plugin window, the settings, the export
  dialog, a tool's window. <kbd>Enter</kbd> is its main button where it has one (**Export…**,
  **Apply**, **Accept**). The four workspace windows are not closed that way.
- A prompt for a name opens with the old name selected: type to replace it, <kbd>Enter</kbd> to
  keep what you typed, <kbd>Esc</kbd> to leave it.
- LoopCraft draws its own title bar on Windows: the toolbar is the title bar, with the window's
  own buttons at its right end. Drag its empty part to move the window and double-click it to
  maximise. macOS keeps the system's title bar. On Linux and the BSDs the desktop decides, as for
  every Crafting App: the desktop's frame where it draws one (X11, KDE, Sway, Hyprland, COSMIC),
  LoopCraft's own on GNOME's Wayland session. Start LoopCraft with `LOOPCRAFT_TITLEBAR=app` or
  `LOOPCRAFT_TITLEBAR=system` to choose for yourself.
- <kbd>Tab</kbd> moves the keyboard focus from control to control in the order they are laid out
  (<kbd>Shift</kbd>+<kbd>Tab</kbd> goes back) and <kbd>Enter</kbd> presses the one it is on: a
  step of the rack, a button of a tool strip. <kbd>Space</kbd> and the other keys stay what they
  are wherever the focus is; only a text field being typed in takes them.

![The mixer floating over the docked channel rack and playlist](images/floating-window.png)

## The browser

The browser's title bar has three keys before its name: the **options** arrow (which tab shows,
Collapse all, Back, Add a folder, Clear the tags chosen), **Collapse all** (closes every open
folder) and **Back** (to the row selected before this one; dimmed when there is none). Its five
tabs are All, Project, Plugins, Files and **Favourites**.

- **Favourites**: star any file, instrument, effect or preset (right-click ▸ **Add to
  favourites**, or the star at the right end of its row under the pointer) and it is listed in the
  Favourites tab. Favourites are remembered between runs.
- **Tags**: right-click a row ▸ **Tags** ticks the tags you have on it, and **New tag…** makes
  one. The **TAGS** key at the left of the footer lists your tags: tick some and the tree shows
  only what carries any of them (it lights while it narrows the tree). Tags are remembered.
- The footer also has the search field, the **folder** key (shows the selected file or folder in
  your file manager) and the **search** key (puts the caret in the search field).
- With a file selected, a panel over the footer shows its title, date, size and path.

See [Browser](browser.md) for what each kind of row does.

## Themes

**Options ▸ Theme settings** offers Charcoal (the default: cool slate greys with a violet accent),
Dark (deeper, towards blue-black) and Light (cool light greys with a deeper violet accent).
**Options ▸ Next theme** goes to the next. The choice is remembered.

![LoopCraft in the Light theme with the settings window on its Theme tab](images/theme-light.png)

## Names in other scripts

The interface is lettered in Roboto Condensed. Names you type in other scripts (channels,
patterns, mixer tracks, markers, files in the browser) are drawn with the shared Crafting Apps
fonts behind it: Japanese, Chinese, Korean, Arabic, Hebrew, Thai, Devanagari and Georgian, and
extra symbols. Every desktop release has them. A build made from source without them shows those
letters as boxes (see [Troubleshooting](troubleshooting.md#names-show-as-boxes)).

![The channel rack with channels named in Japanese, Korean and Chinese](images/other-scripts.png)

## Settings

The Options menu opens the settings window on one of five tabs.

| Tab | What is there |
|---|---|
| Audio | Output device, input device, buffer size, sample rate, **Metronome destination**, **Test tone**, **Rescan devices** |
| MIDI | Input ports to listen to, **Incoming MIDI** (the latest messages from them), **Program change**, the output port, **Rescan devices** |
| General | Interface scale, how often the recovery copy is written, tempo of new projects, typing keyboard, metronome and its sound (Beep, Wood, Cowbell or Tick), reopen the last project on start, show the welcome window on start, **High contrast**, **Reduce motion** (interface scale, high contrast and reduce motion can each follow the system: see [Seeing](#seeing)) |
| Keyboard | Every command with its shortcut |
| Theme | Charcoal, Dark, Light |

Under **Options ▸ Audio settings ▸ Metronome destination**, choose **Output** (the default) to bypass the mixer, or choose **Master** or an insert to send the click through that track’s fader, mute and effects. Choose an empty insert to adjust the click independently of your instruments. The click follows its insert when mixer tracks move. Removing that insert sends the click to **Output**, and so does reverting the project to a saved version that does not have it yet. Undo restores its routing. Offline exports omit the click in every case.

**Reset to defaults** at the bottom puts every setting back (the list of recent projects stays). Settings are kept between runs in
`prefs.json` in the user data folder (see [Troubleshooting](troubleshooting.md)).

**Options ▸ File settings** shows the user data and backup folders, how many backups are kept, the
recovery interval and the folders the browser searches. **Options ▸ Manage plugins** hides built-in
plugins you do not use and stars the ones you want listed first.

## Keyboard shortcuts

**Options ▸ Keyboard shortcuts** lists every command with its menu path and key, and after them
each of [your scripts](scripts.md#your-scripts), under **Tools > Scripts**.

![The Keyboard tab of the settings window: a search field and a list of commands with their shortcuts](images/settings-keyboard.png)

1. Type in **Search commands and scripts** to narrow the list.
2. Click the key box of a command or a script.
3. Press the new keys. <kbd>Esc</kbd> cancels, <kbd>Delete</kbd> clears the shortcut.

Select the **Add time signature change** row to show its button above the list. Activate the
button to enter the meter at the song playhead.

If another command or script had those keys, it loses them and the hint bar says which one. The
small button beside a changed shortcut gives the command its own key back, or leaves the script
without one; **Reset all** does that for every command and script. The defaults are in
[Shortcuts](shortcuts.md).

A script's key runs it with the same [undo rules](scripts.md) as **Tools ▸ Scripts**. The menu shows
the key beside the script. A script cannot have the system's copy, cut and paste keys
(<kbd>Ctrl</kbd> with <kbd>C</kbd>, <kbd>X</kbd> or <kbd>V</kbd>, and <kbd>Shift</kbd>+<kbd>Insert</kbd>
and the like). A key box does not take those keys for anything: the hint bar says so, and the box
waits for other keys. A key stays with the script's name: rename or delete the script and the key
is dropped (at the latest when LoopCraft next starts).

## Keyboard and screen readers

Every control can be reached and worked without a mouse, and a screen reader is told what each
one is. [Accessibility](../accessibility.md) lists how far that goes.

### Moving around

| Key | What it does |
|---|---|
| <kbd>Tab</kbd>, <kbd>Shift</kbd>+<kbd>Tab</kbd> | The next or previous control, in reading order: the menus and toolbar, the browser, then each window. A ring marks the control that has the keyboard. With nothing focused, <kbd>Tab</kbd> goes back to the control you were last on |
| <kbd>Ctrl</kbd>+<kbd>F6</kbd>, <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>F6</kbd> | The first control of the next or previous panel: toolbar, browser, channel rack, mixer, playlist or piano roll (the tab of the one in front, where they share a place), then every open tool window |
| <kbd>F10</kbd> | Puts the keyboard on the menu bar; again takes it off |
| <kbd>Alt</kbd>+a menu's first letter | Opens that menu: <kbd>Alt</kbd>+<kbd>F</kbd> is File, <kbd>Alt</kbd>+<kbd>O</kbd> Options. A command bound to the same keys wins: <kbd>Alt</kbd>+<kbd>T</kbd> adds a time marker until you rebind it, so Tools is reached with <kbd>F10</kbd> and the arrows. On macOS, <kbd>Option</kbd> and a letter opens no menu: use <kbd>F10</kbd> and the arrows |
| Arrow keys | The nearest control in that direction, or the neighbour in a grid (below) |
| <kbd>Space</kbd> or <kbd>Enter</kbd> | Presses the focused control. A list or a window the press opens takes the keyboard, and the key that opened it does nothing more there |
| <kbd>Shift</kbd>+<kbd>F10</kbd> | Opens the focused control's right-click menu, with the keyboard on its first entry |
| <kbd>Esc</kbd> | Lets go of the focused control. In a menu it closes the menu, a submenu first; in a tool window it closes the window. Either way the keyboard goes back to the control that opened it |

In a menu:

| Key | What it does |
|---|---|
| <kbd>↑</kbd> <kbd>↓</kbd> | The entry above or below, round the ends |
| <kbd>Home</kbd>, <kbd>End</kbd> | The first and the last entry |
| A letter or a digit | The next entry that begins with it. While the keyboard is in a menu, letters are not shortcuts and play no notes |
| <kbd>→</kbd> | Opens the entry's submenu; on any other entry of a main menu, the next menu of the bar |
| <kbd>←</kbd> | Closes the submenu; in a main menu, opens the menu before |
| <kbd>Enter</kbd> or <kbd>Space</kbd> | Chooses the entry |

On the bar itself <kbd>←</kbd> and <kbd>→</kbd> go from title to title, and <kbd>↓</kbd>,
<kbd>Enter</kbd> or <kbd>Space</kbd> opens the menu.

With **Tempo** focused, press <kbd>↑</kbd> or <kbd>↓</kbd> to change the tempo by one BPM.
With a sample handle focused, use the arrows to move it by one hundredth of the waveform.
For either control, hold <kbd>Shift</kbd> or <kbd>Alt</kbd> with an arrow for a tenth of a step.
For ten steps, use <kbd>Page Up</kbd> or <kbd>Page Down</kbd> on **Tempo**. On a sample handle,
hold <kbd>Ctrl</kbd> (<kbd>Command</kbd> on macOS) with an arrow.
On a sample handle, <kbd>Home</kbd> and <kbd>End</kbd> move to the limits and
<kbd>Delete</kbd> restores its default position.

Drag a scroll bar to move through a long list or across mixer strips. With focus inside a
scrolling area, use <kbd>Page Up</kbd>, <kbd>Page Down</kbd>, <kbd>Home</kbd> or <kbd>End</kbd>
when the focused control leaves those keys available.

<kbd>F6</kbd> alone is the channel rack's shortcut. Take it off that command in **Options ▸
Keyboard shortcuts** and <kbd>F6</kbd> and <kbd>Shift</kbd>+<kbd>F6</kbd> move between panels too.

### Grids: the rack, the pads, the playlist's headers and the mixer

Where controls stand in rows and columns, the arrows go to the neighbour and <kbd>Tab</kbd> does
not have to visit every one:

| Where | <kbd>Tab</kbd> | Arrows |
|---|---|---|
| A row of the channel rack | Two stops: the row's controls (mute, pan, volume, mixer track, name, selector), then its steps. Each remembers where you were in it | <kbd>←</kbd> <kbd>→</kbd> along the row, <kbd>↑</kbd> <kbd>↓</kbd> to the same control or step of the row above or below. On the steps <kbd>Ctrl</kbd>+<kbd>←</kbd> <kbd>→</kbd> go a beat; <kbd>Space</kbd> or <kbd>Enter</kbd> switches the step |
| The drum pads | One stop | From pad to pad; <kbd>Enter</kbd> or <kbd>Space</kbd> strikes the pad for as long as it is held |
| The playlist's pattern list | One stop | <kbd>↑</kbd> <kbd>↓</kbd> from pattern to pattern; <kbd>Enter</kbd> selects the one to place |
| The playlist's track headers | One stop for all of them, before the grid. It remembers where you were | <kbd>↑</kbd> <kbd>↓</kbd> from track to track and onto a track group's header row (the playlist scrolls along; a folded group's tracks are stepped over), <kbd>←</kbd> <kbd>→</kbd> along a header: name, menu key, padlock, record-arm light, mute light (a track under 40 points tall has only the name and the mute light), or along a group's row: fold arrow, name, mute light. <kbd>Enter</kbd> on the name renames the track; on the menu key it opens the track's menu; on a light it switches it |
| The mixer | Every control of a strip, as before | <kbd>←</kbd> <kbd>→</kbd> to the same control of the strip beside it (the mixer scrolls along), <kbd>↑</kbd> <kbd>↓</kbd> along the strip |

Use the arrows to move between mixer controls. With a knob focused, press <kbd>+</kbd> or
<kbd>−</kbd> to turn it one step. On a strip’s pan or stereo width knob, hold <kbd>Alt</kbd>
with <kbd>+</kbd>, <kbd>=</kbd> or <kbd>−</kbd> for a fine step. Use <kbd>Page Up</kbd> or
<kbd>Page Down</kbd> for a larger change. Each press is one undo step. On a mixer fader, <kbd>↑</kbd> and <kbd>↓</kbd> change
the level and <kbd>←</kbd> and <kbd>→</kbd> move between strips.

Outside a grid, the arrows turn the focused knob. Hold <kbd>Alt</kbd> with an arrow for a finer
step. On plugin parameter knobs, the rack’s pan, volume and swing knobs, **Master volume**, **Master pitch** and
**Tempo**, <kbd>Shift</kbd> with an arrow also takes a fine step. For larger changes on these
controls, press <kbd>Page Up</kbd> or <kbd>Page Down</kbd>, or hold <kbd>Ctrl</kbd>
(<kbd>Command</kbd> on macOS) and press <kbd>↑</kbd> or <kbd>↓</kbd>. On other knobs outside
a grid, <kbd>Shift</kbd> with an arrow takes a larger step.
Drag a knob up to increase its value or down to decrease it.
Sideways movement has no effect. Hold <kbd>Shift</kbd> as you drag for fine control.
Double-click a knob or fader cap to restore its default. A single click on a mixer fader’s
track leaves the level unchanged. Drag the track or the cap to change the level.

### The piano roll and the playlist

With the keyboard on the grid of the piano roll or the playlist (reach it with <kbd>Tab</kbd> or
<kbd>Ctrl</kbd>+<kbd>F6</kbd>), a cursor one grid step wide stands on a key or a track, ringed like
any focused control:

| Key | Piano roll | Playlist |
|---|---|---|
| <kbd>←</kbd> <kbd>→</kbd> | A snap step earlier or later; with <kbd>Ctrl</kbd> a bar | The same |
| <kbd>↑</kbd> <kbd>↓</kbd> | A key up or down; with <kbd>Ctrl</kbd> an octave | A track up or down |
| <kbd>Page Up</kbd> or <kbd>Page Down</kbd> | | Moves the cursor up or down a page of tracks at the same song position |
| <kbd>Home</kbd> or <kbd>End</kbd> | | Moves the cursor to the first or last track outside folded groups |
| <kbd>Insert</kbd> | Writes a note at the cursor, as long as the last one drawn, and selects it until the cursor moves | Places the selected pattern (or automation clip); on a clip, selects it |
| <kbd>Enter</kbd> | Selects the note under the cursor (where notes overlap, the one that started last); where there is none, writes one | As <kbd>Insert</kbd> |
| <kbd>Delete</kbd> or <kbd>Backspace</kbd> | Removes the selection, else the note under the cursor | Removes the selection, else the clip under the cursor |
| <kbd>Shift</kbd>+arrows | Selects the notes between where the cursor stood and where it goes | Selects the clips likewise |
| <kbd>Alt</kbd>+arrows | Moves the selection (else the note under the cursor) a snap step or a semitone, and the cursor with it; with <kbd>Ctrl</kbd> as well, a bar or an octave | Moves the clips likewise (<kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>←</kbd> <kbd>→</kbd>: a bar) |
| <kbd>=</kbd> or <kbd>+</kbd>, <kbd>−</kbd> | Makes those notes a snap step longer or shorter; with none, the next note drawn | Moves those clips' end a snap step later or earlier |
| <kbd>Alt</kbd>+<kbd>+</kbd> <kbd>Alt</kbd>+<kbd>−</kbd> | | Moves those clips' start a snap step earlier or later; what they play stays where it is |
| <kbd>Space</kbd> | Plays and stops, as everywhere | The same |

With snap off the step is a sixteenth in the piano roll and a beat in the playlist. The view
scrolls to keep the cursor in sight. These keys are the grid's only while it has the keyboard; the
piano roll's and playlist's other keys (on their pages) go by where the pointer is.

On the playlist grid, the keys that place, remove, move or trim clips run commands
(`playlist.cursorPlace`, `playlist.cursorDelete`, `playlist.cursorEarlier`,
`playlist.cursorEndLater`, `playlist.cursorStartLater` and the rest). Each edit takes one step to
undo. You can change these keys in **Options ▸ Keyboard shortcuts**. They work on that grid
only and are taken only from one another: binding <kbd>Q</kbd> there leaves <kbd>Q</kbd> a note of
the typing keyboard everywhere else. A horizontal move or trim key with <kbd>Ctrl</kbd> added does the same by a
bar, there too: bind one to <kbd>S</kbd> and <kbd>Ctrl</kbd>+<kbd>S</kbd> on the grid is that
command by a bar, not Save. <kbd>=</kbd> is <kbd>+</kbd>, and <kbd>Shift</kbd> makes no difference
to <kbd>+</kbd> and <kbd>−</kbd>, so such keys are taken from the command that had them.
<kbd>Insert</kbd> and <kbd>Backspace</kbd> also place and remove while those commands keep the
keys they came with; give one another key, or none, and its second key goes too.

The piano roll's editing keys (all but the arrows and <kbd>Shift</kbd>+arrows) are commands: each
is an undo step, and each can be rebound in **Options ▸ Keyboard shortcuts**, where they are listed
by their ids (`pianoRoll.addNote`, `pianoRoll.moveLeft` and the rest; see
[the piano roll](piano-roll.md#from-the-keyboard)). A key given to one of them is the grid's alone
and takes nothing from the commands elsewhere: <kbd>Alt</kbd>+<kbd>←</kbd> still jumps to the
previous marker away from the grid.

### Which keys go where

While a control has the keyboard, it keeps only the keys that press and adjust it:
<kbd>Space</kbd>, <kbd>Enter</kbd>, <kbd>Tab</kbd>, the arrows, <kbd>Home</kbd>, <kbd>End</kbd>,
<kbd>Delete</kbd> and <kbd>Esc</kbd>. Every other shortcut runs as always, and the typing keyboard
keeps playing. While you type in a text field, only shortcuts with <kbd>Ctrl</kbd> run.
<kbd>Esc</kbd>, or a click anywhere else, lets go of the control, and <kbd>Space</kbd> plays and
stops again.

Two things take more while they have the keyboard. An open menu takes the letters, to jump to its
entries. Both grids take their cursor arrows with any modifiers and their editing keys with the
modifiers bound to them. On the playlist, adding <kbd>Ctrl</kbd> to a horizontal move or trim
changes its distance to a bar. The grid treats <kbd>=</kbd> as <kbd>+</kbd> and ignores
<kbd>Shift</kbd> for <kbd>+</kbd> and <kbd>−</kbd>. By default, <kbd>Space</kbd> plays the transport.

### Screen readers

On Windows, macOS and Linux a screen reader hears each control's role, name, state and value:
"Step 5, button, pressed", "Volume, slider, -6.0 dB". Buttons, switches,
sliders, tabs, menu entries, drop-downs, the browser's tree and text fields are all told, and the
reader's own "press", "increase" and "decrease" work on them. The hint bar's text is each
control's description.

In the accessibility tree a row of the channel rack is a group named by its channel ("Kick,
channel 1"), a strip of the mixer one named by its track ("Insert 1"), and the page a window shows
(a sampler's Sample, Amp or Filter) one named as its tab. The controls are inside their group and
named by what they are there ("Audible", "Panning", "Volume", "Open instrument", "Select track",
"Step 5"). A step of the
rack is told with its place in the row ("step 5 of 16") and whether it is on.

The piano roll and the playlist are drawings. Each says what it holds ("Piano roll, 12 notes of
Lead in Pattern 3, 2 selected"), and every note or clip in sight is listed with its pitch or name,
its place and its length, and whether it is selected. While the grid has the keyboard, its value
is where the cursor stands: "C5, bar 2 beat 3", "track 2, bar 5 beat 1". In the piano roll it also
tells the note under the cursor and how many are selected, and, after an editing key, what that
key did: "Note added. C5, bar 2 beat 3, on a note 2 steps long", "2 notes moved. …", "Cannot
move further. …". Moving the cursor on lets that go.

### Seeing

- **Options ▸ General settings ▸ High contrast** gives every theme stronger lettering and a clear
  outline around each control.
- **Reduce motion** stops fades, easing and smooth scrolling; meters show the level as it is
  instead of falling back slowly.
- **Interface scale** enlarges everything: up to 200% from its list, and up to 250% when it follows
  a larger system text size (the most it goes to either way). When the window gets too narrow for the
  toolbar, the groups at its right end are left out whole; **View ▸ Toolbars** chooses which
  groups to keep. A tool window or dialog too large for the workspace scrolls.
- Out of the box all three follow the operating system's own settings, as LoopCraft starts and
  whenever they change: high contrast follows the system's contrast theme (Windows), Increase
  contrast (macOS) or the desktop's contrast preference (Linux); reduce motion follows Animation
  effects (Windows), Reduce motion (macOS) or the desktop's animations (Linux); interface scale
  follows the system's text size (Windows, GNOME, Cinnamon; macOS has none for every app, so it stays at
  100% there). On X11, GNOME and Cinnamon already enlarge every window by the text size, so
  LoopCraft counts it once: an interface scale you set is the size you see. In the browser, high contrast and reduce motion follow the browser's contrast and
  reduced-motion preferences. Setting one in the settings window makes it yours: it no longer
  follows the system. Its **Follow system** light, labelled *on* or *off* (or **Follow system** at the end of the
  interface scale list) hands it back. Settings saved by an earlier LoopCraft do not say whether
  100%, high contrast off or reduce motion off were chosen or simply left alone, so those follow
  the system after the update; any other value you had set is kept.

## Known limits

- The keyboard can trim either edge of a playlist clip and the end of a piano roll note. Fades and the velocity lane require the pointer. Only the piano roll announces what an editing key did. A screen reader can read the notes and clips but cannot act on one.
- <kbd>Tab</kbd> reaches what is on screen: scroll a long rack or mixer to get to the rest.
- The Menu key does not open a control's menu: use <kbd>Shift</kbd>+<kbd>F10</kbd>.
- No screen reader was run against this version: what is described is what LoopCraft tells one.
- The web version does not talk to screen readers: it paints into one canvas. The keys work there as on the desktop.
- Which windows float, and the snap setting, are not part of the project file.
- The Audio and MIDI tabs depend on the build: one without device access says so there instead of
  listing devices.
- Arabic and Hebrew names are drawn left to right, letter by letter, and Arabic letters are not
  joined: the interface does not lay out right-to-left text yet.
- The web version has no fonts for other scripts: names in them show as boxes there.
- Device changes were not tested on hardware for this manual.
- No localisation: the interface is in English.
