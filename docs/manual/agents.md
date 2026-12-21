# For agents

Everything in LoopCraft is a command with an id, and the controls on screen have names, so a script
or an AI agent can do what a person does: over MCP, from the command line, or over a local control
channel that clicks, drags, types and takes screenshots.

That is documented once, in **[docs/agents.md](../agents.md)**. The methods of the control channel
are listed at the top of
[`crates/ui-egui/src/control.rs`](../../crates/ui-egui/src/control.rs).

Two things from this manual that help there:

- The [generated command table](_generated/shortcuts.md) lists every command id.
- The plugin ids and parameter ids that `channel.add`, `mixer.addEffect`, `channel.param` and
  `mixer.effect` take are in the generated [instrument](_generated/instruments.md) and
  [effect](_generated/effects.md) tables.

This manual was written that way: each page comes from scripted runs of the headless snapshot
example, checked against `engine.inspect`.

Menus are controls too while they are open. The main menu is `menu.file` … `menu.help`, a command
in it `menu.<command id>`; the menu of a control is `<control>.menu.<item>`; the rows of a
drop-down are `<control>.<n>`. The menus of the editors' grids are `playlist.menu.<item>` (a
clip), `playlist.point.<item>` (an automation point) and `piano.menu.<item>`. The full table is in
[docs/agents.md](../agents.md#automation-ids).

Checked for this manual, in the headless harness:

- `ui.click` with `"double": true` is a double-click.
- A click by id on a menu row that is scrolled out of sight scrolls to it first.
- `harness.advance` moves the playhead where no sound card does, so recording can be scripted.
- `file.exit` run as a command asks about unsaved changes, then closes the window.
- The tools in hand are view state: `view.arrange.tool` (the playlist) and `view.piano.tool` in
  `engine.inspect`.
- `ui.widgets` marks a painted control that shows nothing in the hint bar with `"hint": false`.
  A test walks every panel and tool window and fails on one.
- `ui.widgets` gives a control's `value` where a screen reader is told one: the transport's
  position, a fader's or a knob's setting, a meter's peak, a read-out of the performance monitor.
- `preset.save`, `preset.rename` and `preset.delete` keep your own presets; `preset.list` marks
  them `"user": true` and `preset.apply` takes either kind. Several plugins share preset names
  (Bell, Loud, …): give `preset.apply` the plugin's `kind` too (a plugin id such as `"fm"`) and
  it refuses, with an error and no change, a channel or effect slot that holds another plugin,
  rather than loading that plugin's preset of the same name. `channel.saveState` and
  `channel.loadState` write and read `.loopchan` files as `mixer.saveState` and `mixer.loadState`
  do `.loopmix` ones. `file.recent` lists the recent projects, or opens one by `index`.
- A command never asks a question: `preset.save` replaces a preset of the same name, and
  `file.open` replaces the open project. The questions are the interface's.

## Known limits

- `ui.widgets` marks painted controls only: the rows of an open menu and the typed-in fields
  carry no `hint` mark, with or without a hint.
- The list of recent projects is kept by the desktop app: a session driven without it
  (`loopcraft-cli`, the MCP server) opens and saves without adding to it.
