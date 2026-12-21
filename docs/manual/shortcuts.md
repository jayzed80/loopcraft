# Shortcuts

What you can do here: look up the key for a command, and change it.

The full list, with every command's id, label, menu path and default key, is generated from the
app's command table: **[Commands and default shortcuts](_generated/shortcuts.md)**.

To change a key, see [Keyboard shortcuts](interface.md#keyboard-shortcuts) on the interface page.
The table shows the defaults, not your changes; **Options ▸ Keyboard shortcuts** shows what is
bound on your machine.

## The ones worth learning first

| Key | What it does |
|---|---|
| <kbd>Space</kbd> | Play / stop |
| <kbd>Shift</kbd>+<kbd>R</kbd> | Record on and off |
| <kbd>Ctrl</kbd>+<kbd>E</kbd> | Step edit on and off (over the playlist with clips selected, it splits them at the playhead) |
| <kbd>L</kbd> | Pattern / song mode |
| <kbd>F10</kbd>, <kbd>Alt</kbd>+a menu's first letter | The menu bar: see [Keyboard and screen readers](interface.md#keyboard-and-screen-readers) |
| <kbd>F5</kbd> <kbd>F6</kbd> <kbd>F7</kbd> <kbd>F9</kbd> | Playlist, channel rack, piano roll, mixer |
| <kbd>Alt</kbd>+<kbd>F8</kbd> | Browser |
| <kbd>F8</kbd> | Plugin picker |
| <kbd>F4</kbd> | Find next empty pattern (after the selected one, or a new one) and name it |
| <kbd>Ctrl</kbd>+<kbd>F4</kbd> | Find next empty pattern without naming it |
| <kbd>F2</kbd> | Rename the selected pattern |
| <kbd>Ctrl</kbd>+<kbd>Z</kbd>, <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>Z</kbd> | Undo, redo |
| <kbd>Ctrl</kbd>+<kbd>S</kbd> | Save |
| <kbd>Ctrl</kbd>+<kbd>R</kbd> | Export |
| <kbd>Ctrl</kbd>+<kbd>M</kbd> | Metronome |
| <kbd>Ctrl</kbd>+<kbd>T</kbd> | Typing keyboard to piano |
| <kbd>Ctrl</kbd>+<kbd>H</kbd> | Stop sound |
| <kbd>Ctrl</kbd>+<kbd>F</kbd> | Search the browser |
| <kbd>Alt</kbd>+<kbd>T</kbd> | Add a time marker at the playhead |
| <kbd>Alt</kbd>+<kbd>Right</kbd>, <kbd>Alt</kbd>+<kbd>Left</kbd> | Jump to the next, the previous time marker |
| <kbd>F12</kbd> | Close all windows |

Some keys belong to one window and are on that window's page: the piano roll's
<kbd>Ctrl</kbd>+<kbd>Q</kbd> to quantise and <kbd>Ctrl</kbd>+<kbd>A</kbd> to select all, the arrow
keys that transpose. They are not commands of their own, so they are not in the generated table
and the shortcut editor does not list them. The editing keys of the piano roll's grid cursor
(`pianoRoll.addNote` and the rest) are commands, and are listed and rebound like any other; they
run only while the grid has the keyboard (see [the piano roll](piano-roll.md#from-the-keyboard)).

## Known limits

- On macOS, <kbd>Ctrl</kbd> in these tables is <kbd>Cmd</kbd>.
- While the typing keyboard is on, letter keys without a modifier play notes.
- A window's own keys cannot be changed, and neither can the keys that move the keyboard among
  the controls (<kbd>Tab</kbd>, <kbd>F10</kbd>, the arrows) or let go of them (<kbd>Escape</kbd>):
  no command or script can have them. Like the piano roll, the playlist has rebindable grid commands
  (`playlist.cursor…`) for placing, moving, trimming and removing clips. Each grid has its own bindings.
- Record is <kbd>Shift</kbd>+<kbd>R</kbd> and not <kbd>R</kbd> alone, which is a note of the
  typing keyboard. <kbd>Alt</kbd>+<kbd>T</kbd> is Add time marker, so it does not open the Tools
  menu: use <kbd>F10</kbd> and the arrows, or rebind the marker.
