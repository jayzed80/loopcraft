# Performance mode

Play the playlist live: launch its clips like pads, switch between them in time, fire whole
columns at once, and record what you play back into the playlist.

![The performance window on the demo song: two clips playing with their rings going round, one waiting for the next bar](images/performance.png)

## Starting

- **Tools ▸ Macros ▸ Prepare for performance mode** gets the song ready and opens performance mode:
  every clip is set to loop, every clip's start moves to the nearest bar line (one undo step), and
  the performance window opens.
- **Tools ▸ Performance mode** opens it as the song is. Choose it again, or close the window, to
  leave: every track stops and the transport stops.

While performing, the transport starts from the first bar line after the end of the song and runs on
from there instead of going round: the song itself does not play, only what you launch. Stopping the
transport stops every track and goes back to that bar line.

## The window

- **Rows** are the playlist tracks that hold clips, **columns** the places in the song where clips
  start. Each pad is a clip, in its pattern's (or for audio, its channel's) colour, with its launch
  mode written under its name. An empty place has no pad.
- **Press a pad** to launch its clip. It waits for the next line of the launch quantisation (an amber
  outline blinks while it waits), then plays from its own start, round and round, in time with
  everything else; a ring on the pad goes round with it and the pad is outlined in green. Launching
  another clip on the same track switches to it at the next line, in place of any clip the track
  still waited for. If the transport stands, a launch starts it.
- **The keys above the columns** are scenes: one launches every clip of its column, on every track,
  at the same line. Tracks with nothing in that column play on.
- **Queue** makes launches on one track wait their turn: a clip launched while the track still waits
  for clips starts at the line after the last of them, so the clips play in the order you pressed
  them, one line after another (up to eight waiting at once). Scenes still start every track at the
  same line, in place of what the tracks waited for.
- **The square key** left of a track stops it at the next line and calls off every clip it still
  waited for; **Stop all** stops every track. Letting go of a gate clip's pad stops it at once; the
  clips queued after it still start at their lines.
- **Launch** sets the quantisation: none (at once), 1 beat, 1 bar (the default), 2 bars or 4 bars.
  Bars are counted from the start of the song, so 2 and 4 bars fall on even bar lines.
- **Right-click a pad** for its launch mode:

| Mode | What the clip does |
|---|---|
| Loop (default) | Repeats until stopped; launched again while it plays, it plays on |
| Retrigger | Repeats until stopped; launched again, it starts over at the next line |
| Trigger | Plays once to its end; launched again, it starts over |
| Gate | Repeats while its pad is held down, and stops the moment it is let go |

The launch modes, the quantisation, Queue and what plays belong to this session: they are not saved with
the project.

## Recording a performance

**Record** in the window starts a take. Play as you like; press it again (or leave performance
mode) to end the take. Everything you played is written into the playlist where it played, on the
track it played on: one clip for every time round, the last one cut where you stopped. A take played
in one arrangement is one undo step. Because the performance runs after the end of the song, the take
lands after it: move it where you want it, or keep the song and the jam side by side. Switching to
another [arrangement](playlist.md#arrangements) during a take writes what you played so far into the
arrangement you played it in, as part of the switch's undo step. The clips that were playing, and
those waiting to start, stop at the switch, and the take goes on in the one you switched to: launch
its clips there. What you play there is written, in an undo step of its own, when the take ends or at
the next switch. Undoing the switch takes back what it wrote.

## With the keyboard

The pads are one Tab stop: the arrow keys go from pad to pad, and <kbd>Enter</kbd> or
<kbd>Space</kbd> launch the pad that has the keyboard (held down, they hold a gate clip). A screen
reader hears each pad as its track, its clip, its column and its state, like "Drums, Drum fill clip
4, queued".

## With a MIDI controller

Choose a channel in the **MIDI pads** list (off by default). Notes on that channel from any open MIDI
input launch pads instead of playing the selected channel: note 36 (C3) is the first column of the
first row, the next seven notes the columns after it, and each following row of eight notes the next
track that has clips. A note that is let go lets go of its pad (which stops a gate clip). Notes on
other channels play as they always do, and controller links keep moving their parameters while you
perform.

## What does not work yet

- Automation clips are not launched: performing plays only pattern and audio clips, and tempo
  automation does not play.
- Only the first eight columns of a track can be reached from a MIDI controller, and the note layout
  is fixed. A controller's knobs cannot launch clips.
- A clip's launch mode belongs to its place in the playlist: moving or deleting other clips can give
  a clip another's mode.
- Notes that started in a clip that is switched away from are let go there, but a drum or a one-shot
  sample rings out as it would anyway.
- A take keeps at most about a thousand launches and four thousand clips.
- Nothing has been listened to on a real device or launched from a real MIDI controller yet: the
  timing is checked sample for sample against the playlist in tests.
