# Scripts and macros

Everything LoopCraft does is a command with an id and parameters. A script writes commands down,
one a line, so that a job you do often is one click: build a beat, route a project, export every
pattern. You can type scripts, record them from what you do, run them from the Tools menu, from the
command line or from an AI agent.

## A first script

**View ▸ Script output** opens a window with a prompt at its top. Type

```loopscript
transport.tempo {"bpm": 128}
```

and press <kbd>Enter</kbd>: the tempo changes and the window lists the line with what the command
answered. Click a line to read its whole answer below the list. <kbd>Tab</kbd> completes a command
id (the line under the prompt lists those that match, and once the id is whole it shows the
parameters the command takes), <kbd>↑</kbd> and <kbd>↓</kbd> bring back what you typed before.
**Save as script** keeps the lines that ran as one of your scripts.

Every command and its parameters are in the [command table](_generated/shortcuts.md) and in
`loopcraft-cli commands`.

## The language

A script is a text file ending in `.loopscript`:

| Line | What it does |
|---|---|
| `command.id {json params}` | Runs the command, as `loopcraft-cli run -c` does; no parameters is `{}` |
| `# words` | A comment; blank lines are skipped |
| `$name = <json>` | Sets a variable: a number, text in quotes, a list, an object |
| `${name}` | Puts the variable in a line; inside quotes, its text (`"Take ${n}"`) |
| `${result}`, `${result/clip}` | What the last command answered, and a part of it by [JSON pointer](https://www.rfc-editor.org/rfc/rfc6901) (`/notes/0/key` reaches into lists) |
| `repeat 4 {` … `}` | Runs the lines between 4 times; `${i}` counts the turns from 0. A list repeats once for each of its items: `repeat ${steps} {` |
| `stop if $result/pattern == 3` | Ends the script when the two sides are equal; a pointer to nothing reads as `null` |
| `# undo: each` | Makes each command an undo step of its own |

References can hold references: with `$steps = [0, 6, 10]`, `${steps/${i}}` is the item of the
turn. There are no sums: lists stand in for them. Nothing else is part of the language, and a
script touches no file except through the commands it runs.

**All or nothing.** The whole script is read before anything runs: an unknown command, an
unclosed repeat or a bad variable name stops it there, with its line number. A command that fails
while it runs stops it too, and the project goes back to what it was before the script (files the
script wrote stay written, and the project counts as unsaved). A script that runs is one undo step
(<kbd>Ctrl</kbd>+<kbd>Z</kbd> takes it all back), unless it says `# undo: each`, it opens a
project or saves it under another name, or it undoes or redoes (`edit.undo`, `edit.redo`,
`edit.step`): then each command is a step, as it would be by hand, and an undo is no edit of its
own, so a later `edit.redo` still brings back what it undid.

**Bounds.** A script holds up to 10,000 lines (1 MB), runs at most 100,000 lines and turns of a
repeat in all, nests repeats 8 deep and runs other scripts 4 deep. Past a bound it stops with an
error that says which.

`script.check` reads a script without running it: unknown commands, broken JSON and variables used
before they are set are errors, and a parameter the command does not list is a warning.

## JSON-lines scripts

`loopcraft-cli script` also runs a file ending in `.jsonl` (or `.json`, `.ndjson`): one
`{"id": "<command>", "params": {...}}` object per line, `params` optional, blank lines and lines
starting with `#` or `//` skipped. It has none of the language above: no variables, repeats or
`stop if`. `loopcraft-cli describe <command>` prints a line to start from, with `"<name>"` where a
value goes; its `params` text says which parameters are needed and which are alternatives.

It holds to the same size limits as a script (1 MiB, 10,000 lines). The whole file is read and
checked first: a line that is not JSON, or has no `id`, stops it before anything runs. After that
it is **not** run whole or not at all: the first command that fails stops the script with its line
number, and what the commands before it did stays done, files they wrote included (a `file.save` or
`file.export` partway through). Put file outputs last, or use `--save` and `--bounce`, which only
run once every line has.

## Recording a macro

1. **Tools ▸ Scripts ▸ Record macro**. From here on every command you run is kept, whatever you
   use: a menu, a key, a click on a step, a fader.
2. Do the job once.
3. **Tools ▸ Scripts ▸ Stop recording**. The **Script output** window opens with the macro, a line
   a command; **Save as script** names it.

The many steps of one drag of a fader, a knob or the tempo are kept as the last one; drags that add
or move things (painting notes, moving clips) keep every step. While automation is recorded every
step is kept. What a script runs while you record is not recorded twice.

## Your scripts

Your scripts are kept in the `scripts` folder of the user data folder
([Troubleshooting](troubleshooting.md) says where that is). **Tools ▸ Scripts** lists them: a
click runs one; when it fails, the Script output window opens on the line that failed. Give a
script a key in **Options ▸ Keyboard shortcuts** ([Keyboard shortcuts](interface.md#keyboard-shortcuts))
and the key runs it the same way. **Tools ▸ Scripts ▸ Open scripts folder** shows the folder, where you can edit them in any text
editor, copy them from a friend or delete them.

From the command line:

```sh
loopcraft-cli run song.loopproj --script beat.loopscript --save song-beat.loopproj
loopcraft-cli run --demo -c 'transport.tempo {"bpm": 90}' -c 'file.export {"path": "slow.wav"}'
```

Each `--script` file and each `-c` line runs as a script of its own, in order. An agent runs one
with the MCP tool `run_script`, or `script.run` (`text`, `path` or `name`) through `execute`.

## Examples

### A four-on-the-floor beat

On a new project (**File ▸ New**: Kick, Clap, Hat and Snare):

```loopscript
# Kick on every beat, clap on two and four, hats between the beats.
transport.tempo {"bpm": 124}
channel.fillSteps {"channel": 0, "every": 4}
channel.fillSteps {"channel": 1, "every": 8, "offset": 4}
channel.fillSteps {"channel": 2, "every": 4, "offset": 2}
# Quiet snares on a few off-beats: a list, and a repeat that goes through it.
$ghosts = [7, 10, 15]
repeat ${ghosts} {
  channel.step {"channel": 3, "step": ${ghosts/${i}}, "on": true}
  step.set {"channel": 3, "step": ${ghosts/${i}}, "velocity": 0.35}
}
```

### A bass line from a new channel

`$result` is what the last command answered: here, where the new channel is.

```loopscript
channel.add {"kind": "triple-osc", "name": "Bass"}
$bass = ${result/channel}
tools.riffMachine {"channel": ${bass}, "progression": "1 5 6 4", "octave": 3, "bars": 4}
channel.routeToFree {"channel": ${bass}}
```

### Route every channel to its own mixer track

```loopscript
# The list of instruments says how many channels there are.
view.generatorsInUse {"open": false}
repeat ${result/plugins} {
  channel.routeToFree {"channel": ${i}}
}
```

### Export each pattern as a WAV file

```loopscript
# Put a folder of yours here; the files are pattern 0.wav, pattern 1.wav, …
$folder = "C:/Users/me/Music/patterns"
pattern.select {"pattern": 0}
repeat 999 {
  file.export {"path": "${folder}/pattern ${i}.wav", "mode": "pattern"}
  pattern.select {"delta": 1}
  # Past the last pattern the selection stays where it was.
  stop if $result/pattern == ${i}
}
```

### Humanise every pattern

```loopscript
view.generatorsInUse {"open": false}
$channels = ${result/plugins}
pattern.select {"pattern": 0}
repeat 999 {
  $pattern = ${i}
  repeat ${channels} {
    note.humanize {"pattern": ${pattern}, "channel": ${i}, "velocity": 0.06, "timing": 3}
  }
  pattern.select {"delta": 1}
  stop if $result/pattern == ${pattern}
}
```

## Known limits

- There is no arithmetic and no `if` beyond `stop if`, which ends the whole script, not a repeat.
- Variables typed into the prompt last until you close LoopCraft; a script's own end with it.
- A script's keyboard shortcut is kept by its name: a renamed script needs its key given again.
- A recorded macro replays commands, not the pointer: a drag that depends on where things were on
  screen replays what it did to the project, which is what you want almost always.
- **Script output** keeps the last 500 lines, and of an answer longer than 4 KB only its size.
