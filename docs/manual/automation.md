# Automation

What you can do here: make a parameter change over the course of the song with an automation clip,
shape its curve, add an LFO to it, record the moves you make, and link parameters to the knobs of a
MIDI controller.

## Making an automation clip

Right-click the control and choose **Create automation clip**:

- a mixer fader or pan knob, a send knob, an effect's mix knob;
- a channel's volume or pan knob in the rack;
- any knob in an instrument or effect window;
- the tempo display.

An installed (CLAP or VST3) instrument or effect keeps its knobs in its own editor: in its window in
LoopCraft, pick one of its parameters under **Automate a parameter…** instead. The list holds the
parameters the plugin lets a host automate, and fills in once the plugin has loaded. The clip starts
flat at the parameter's default, and its curve spans the parameter's whole range.

The clip appears in the playlist on the first unlocked track that plays (neither it nor its track group is muted; a soloed track plays even when its group is muted) and has no
clips, else the first unlocked track that plays, else the first unlocked track with no clips, else
the first unlocked track. It is as long as the song, flat at the control's present value. It is also listed under the patterns at the left of the playlist, from where you can
place it again; right-click it there to delete it.

**Add ▸ Automation for last tweaked parameter** does the same for whatever you moved last.
**Tools ▸ Last tweaked** shows which parameter that is.

While a clip plays, the parameter follows its curve. Where no clip plays, the parameter stays where
you set it.

## Editing the curve in the playlist

With the draw tool:

- Click the clip to add a point; drag a point to move it. Right-click a point for its menu.
- Drag the handle in the middle of a stretch to bend it.
- With **STEP** on in the playlist's title bar, drag across the curve (below the clip's name) to
  write a point on each grid line you cross, at the height you pass it. While you hold
  <kbd>Shift</kbd>, the level before each line you cross holds until that line and jumps there. The
  stroke replaces the points it spans, every clip of the curve shows it, and it is one undo step. A
  curve holds at most 16384 points: a stroke that would fill it stops there, and the status bar says so.

With the draw or select tool, <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+drag inside a trimmed clip slides the curve under it
without moving the clip: left to play a later part of the curve. It stops where the curve starts and
ends. Other clips of the same curve keep playing the part they did.

Every clip of a curve plays that one curve, so editing its points changes them all. To edit one
placement on its own, click the triangle at the clip's top right or <kbd>Alt</kbd>+right-click the
clip, then choose **Make unique**. The clip keeps its place and trim and gets a numbered copy of
the curve with the same target, points, LFO and colour.

![An automation clip for the Lead track's volume in the playlist, with the menu of one of its points open on the Mode submenu](images/automation-clip.png)

The point menu:

| Item | What it does |
|---|---|
| Mode | The shape of the stretch after this point: **Single curve**, **Hold** (stays until the next point), **Smooth**, **Half sine**, **Stairs**, **Pulse** |
| Steps | How many stairs or pulses |
| Reset tension | Straightens the stretch |
| Type in value… | Sets the point's level in the target's own units: "-6 dB", "50% left", "138 BPM", "on", or a choice by its name ("High pass", "4 bars"): whatever the point's read-out shows |
| Copy value, Paste value | |
| Delete | |

## Merging clips

Select automation clips of one parameter that follow each other, each starting where the one before
ends (on one track or on several), open the menu of one of them and choose **Merge selected clips**.
One new clip takes their place on the first clip's track: its curve is what each of them played, at
the same song positions, and it drives the first clip's parameter. Where two clips meet at the same
level the new curve has a single point. The selected clips must have matching Min and Max
settings. The merged clip keeps that output range, including when it is inverted.

The curves of the clips you merged stay as they were, so their other placements in the playlist play
on unchanged. Undo brings the clips back. Clips with a gap between them, overlapping clips, clips of
different parameters, a muted clip next to one that is not, clips on a muted track next to ones on a
track that plays, and a clip with its LFO on are not merged. Neither is a clip that starts or ends
inside a curved or stepped stretch of its curve (move that edge onto a point first), nor clips that
another playing clip of the same parameter plays over in one place and under in another, which one
clip cannot reproduce. Tempo clips are merged only while every tempo clip in the playlist, merged or
not, is made of straight lines and holds (and has no LFO on): song time under a curved or stepped
tempo stretch is worked out in steps between the clips' edges and points, which a merge moves, so the
song's timing could change.

## The automation editor

Double-click a clip, or open its menu (the triangle at its top right) and choose **Edit curve…**,
for the curve at full size.

![The automation editor with a four-point curve, its tools above and its commands below](images/automation-editor.png)

- **Draw**: click to add points, drag to draw a run of them.
- **Line**: drag a straight ramp.
- **Select**: drag a box around points; drag the selection to move it as one.
  <kbd>Ctrl</kbd>+<kbd>A</kbd> selects every point, <kbd>Delete</kbd> removes the selected ones.
- **Snap**: points land on the grid of the toolbar's snap setting.
- **Slide**: dragging a point takes every point after it along, keeping their spacing and levels.
  The switch also applies when you drag a single point with Select or in the Playlist.
- The scale at the left reads in the target's units.

Full-length Playlist clips follow the end of the curve when you slide points, move a selection,
draw, paste or stretch time. Moving a selection and pasting work this way even with Slide off.
When the level jumps at the last tick (Hold, Stairs or points sharing a tick), the clip leaves
one step for that level to play, even if you drag the point straight up or down with Slide off.
A full-length clip lasts at least one bar. Inside that bar overlapping clips keep their usual
order. In the extra time added for a jump, the next clip on the same control takes over.
Mute it or move it away to hear the last level again.
Trimmed clips and clips that start partway through the curve keep their length.

Along the bottom: **Simplify** (drops points a straight line already covers, within the tolerance in
the box beside Paste), **Flip vertically**, **Flip horizontally**, **Copy**, **Paste** (after the
curve's end), **Delete**, **Scale levels** and **LFO…**.

## Output range

Choose **Properties and LFO…** in the clip's menu or **LFO…** in the editor. **Min** sets the
output at the bottom of the curve and **Max** sets it at the top. Both knobs show the target's
units, such as dB for a mixer fader. Set **Min** above **Max** to invert the response.

The range applies after the LFO, even when the LFO is off. For example, a range of 0.4 to 0.8
sends a level of 0.6 at the midpoint. The points and the Playlist drawing stay the same.
Double-click each knob to restore the full range.

Recording a fader or linked controller writes the curve level for the requested output.
Moves beyond the range record at the nearest endpoint. When Min and Max match, the clip sends
that single level. An enabled LFO still modulates the recorded curve before the range is applied.

## LFO

**Properties and LFO…** in the clip's menu, or **LFO…** in the editor, adds an oscillation on top of
the drawn curve.

![The automation clip's properties: the LFO switched on, a sine one beat long at 50% depth, previewed over the curve](images/automation-lfo.png)

| Control | What it does |
|---|---|
| LFO light | On or off |
| Shape | Sine, triangle, saw, square or random hold |
| Sync | Timed by the song's beats; off, by the clock in Hz |
| Multiply | The LFO takes away from the curve instead of swinging about it |
| Rate | One cycle's length in beats, or its speed in Hz |
| Depth, Phase | How far it swings and where in its cycle it starts |

The LFO depends only on the position inside the clip, so it sounds the same on every pass and in
the export, the random shape included.

## Recording automation

1. Switch on **Options ▸ Record automation**.
2. Arm **Record** and play the song in **song mode**: automation is not recorded in pattern mode,
   though notes are.
3. Move a fader or knob, or your MIDI keyboard's pitch wheel. With **Remote control** on, you can
   also move a MIDI controller [linked to that parameter](#midi-controller-links).

The move is written as a curve for that parameter, thinned to a point a sixteenth, in a new clip if
the parameter had none. The whole pass is one undo step, unless you make another edit during it: what is
recorded after that edit is a step of its own, and Undo takes the steps back newest first.

- **Pitch wheel**: written into the selected channel's **pitch** curve, as its own pitch plus the
  bend (its **Bend range** of the wheel's travel), back to the middle when you let it go. Where
  none of the curve's clips plays, a new clip of it is placed there. You hear the bend once, from
  the wheel, for as long as you hold it: the curve's bend is set aside until you let go. It bends no
  further than the output range of the curve playing there. A bend still held when you stop, reach a
  Stop marker, move the playhead, change arrangement or switch Record off is written up to that point. While
  recording as on playback, every built-in synth bends held notes; the sample players (Sampler,
  Slicer, SoundFont, Granular, Drum Pads) and the drum synths take the pitch as each note starts and keep it. A plugin instrument's wheel is not recorded: it bends by its own range, which a
  channel's pitch curve does not reach.
- **Mod wheel and other controllers**: a controller [linked to a parameter](#midi-controller-links)
  writes that parameter's curve, with Remote control on. Where none of the curve's clips plays, it
  only moves the parameter, as a fader does. An unlinked mod wheel does nothing.
- **Sustain pedal**: not a curve: the notes it holds are recorded that much longer
  ([Recording](recording.md#playing)).

## MIDI controller links

Right-click a control and choose **Link to controller…**, then move a knob or slider on your MIDI
controller. From then on that controller moves the parameter. The hint bar says what is waiting.

**View ▸ Remote control** lists the links and removes them. The drop-down on each link sets how
the controller moves its parameter:

- **Default**: one to one.
- **Inverted**: the other way round.
- **Log scale** / **Inverted log scale**: more sensitive at the low end / the high end.
- **Switch**: the bottom of the range until the controller passes halfway, then the top.
- **First half** / **Last half**: the controller sweeps the lower / upper half of the range.

Changing it is an undo step.

![The Remote control window listing one link: controller 7 on channel 1 moves the Hats track's volume](images/remote-control.png)

- **Remote control** (also **Options ▸ Enable MIDI remote control**): while off, the links are not
  heard.
- **Multilink** (also **Options ▸ Multilink to controllers**): every control you tweak waits for a
  controller; move one for each, in the same order.
- **Auto accept** (on by default): the first controller you move is linked at once. Switched off,
  it is only detected: the window opens and shows it ("Detected: CC 10 (ch 1) for Kick volume"),
  keeping the last one you moved. **Accept** links it. **Cancel** or closing the window stops
  waiting, even before you move a controller.
- The sustain pedal and the pitch wheel link like any knob. Linked, with Remote control on, they
  move their parameter instead of holding or bending the notes; unlinked, they keep playing the
  selected channel.

Links are saved with the project. Ordinary controller moves stay outside the undo history.
Undo and redo keep pending links in order. A request is canceled if its parameter disappears or
its slot now belongs to another mixer track or effect.
Moves recorded as automation belong to the pass's undo step.

### Global links

A global link works in every project and is kept with your preferences, so it survives
**File ▸ New**, opening another project and restarting LoopCraft. In **View ▸ Remote control**,
**Global** on a row makes that link global; global links are listed in a section of their own,
where **Project** makes one this project's own again. A link keeps its mapping as it moves between
the lists; the mapping of a global link is saved with your preferences at once and is not an undo
step.

Undo and Redo affect only the project side of a conversion. If you choose **Project** and then
undo, the link disappears from both lists. Redo restores the project link. Choose **Global** on
that row to restore it in your preferences.

- A project's own link on the same controller wins over the global link.
- A global link whose parameter the open project does not have is skipped.
- A controller is its number and its MIDI channel: sent on another channel, it is another
  controller and its global link does not apply.

## Known limits

- Channel pitch under automation moves a held note of every built-in synth, once per audio block;
  the sample players and the drum synths keep the pitch a note started at. Instrument knobs move
  inside a held note only for the oscillator synths (Triple Osc, Bass Line, FM, SuperSaw and the
  Wavetable's position, LFO and filter); other knobs and channel note settings change from note
  to note.
- Automation is read once per audio block.
- An installed plugin is sent its automated parameters as each audio block starts, while the song
  plays, in the blocks it processes: switched off, or held by its editor, it is sent nothing. Where
  no clip plays it keeps the value the last clip left. A MIDI controller or a control-surface control
  cannot be linked to its parameters; a Peak or Envelope Controller can drive one.
- A tempo curve moves the song and its export. An audio clip of a sampler stretched to tempo follows
  the curve; notes that play a stretched sampler, and a looping or reversed one, keep the stored tempo.
- A [Peak Controller](effects.md#peak-controller) and an [Envelope Controller](effects.md#envelope-controller)
  are effects: each drives one control, from the level of its mixer track or from an envelope its
  notes start.
- Controller recording was checked during song playback with simulated MIDI messages. Testing
  with a hardware controller is still pending.
