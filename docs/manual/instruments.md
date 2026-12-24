# Instruments

What you can do here: add any of the seventeen built-in instruments to the channel rack, shape its
sound with its knobs, load a factory preset, and automate any knob.

Add one with **+** in the [channel rack](channel-rack.md), from the **Add** menu, from the plugin
picker (<kbd>F8</kbd>) or by dragging it from the [browser](browser.md) onto the rack. Its window
opens as it is added; click a channel's name to open it again. <kbd>Esc</kbd> closes it.

![The Triple Osc window: a presets bar, three rows of oscillator controls, an envelope and a filter, and the CHANNEL bar](images/instrument-triple-osc.png)

## The instrument window

- **PRESETS** bar: click it for the factory presets of this instrument, and under them
  [your own](#your-own-presets).
- **Knobs**: drag up or down; double-click for the default. The value is shown underneath.
- **Boxes** (a wave shape, a switch): click for the next choice, right-click for the previous one.
- **Right-click a knob** for **Create automation clip** and **Link to controller…**
  (see [Automation](automation.md)).
- **CHANNEL** bar: the note settings every channel has (see
  [Channel rack](channel-rack.md#channel-settings)).

Every change is an undo step.

The exact parameters, ranges and defaults of each instrument are in the generated
[instrument parameter tables](_generated/instruments.md).

## Sampler

Plays an audio file across the keys and shapes each note: an envelope, a filter, an LFO and a pitch
envelope. The bar under the presets shows the sample's waveform; click it to load a file, and click
**Edit** on it to open the [audio editor](audio-editor.md). Drag the **S** and **E** lines on it
to set where notes start and end in the sample and, while it loops, the two lines of the loop
(in the accent colour) to set where it goes round; <kbd>Alt</kbd> moves a line a tenth as far as
the pointer, a double-click puts it back, and with the keyboard on one the arrows move it. Each
drag is one undo step.

![The Sampler window on its Sample page: the waveform with the play region and a crossfaded loop, the row of pages, and the knobs of the page](images/instrument-sampler.png)

It has more knobs than fit one window, so they are on five pages; the keys under the waveform turn
them. Every knob can be automated wherever it is. As a sampler comes, everything on the Filter, LFO
and Pitch pages is off and it simply plays its sample.

**Sample** is what is played: the root key, **One shot** (a short note plays the sample to its end;
off, a note lasts as long as it is held), start and end points, reverse, gain, a loop (forward or
ping-pong) with its own start and end, and a declick fade. **Crossfade** lets the end of a forward
loop cross over into its start, at equal power and for at most half the loop, so a loop cut anywhere
goes round without a step; the loop is shorter by what crossed over, and the waveform shows it as a
cross at the loop's end. **Interpolation** is how the sampler reads between two samples when it
plays off the sample's own pitch: **Linear** is cheap, **Cubic** costs a little more and keeps a
sample played far below its pitch cleaner. **Vel > start** makes a soft note start further into the
region (past the hardest of the attack) and **Random start** starts every note at a place of its
own, up to that share of the region.

**Stretch: To tempo** time-stretches the sample so that a loop recorded at **Tempo** follows the
project's tempo. **Pitch** (on the Pitch page) then shifts it without changing its length.
**Stretch quality** says what the stretch keeps best: **Tonal** uses long grains, for chords and
held notes; **Rhythmic** passes every hit through as it is and stretches what lies between the
hits, for drum loops (low held notes may flutter). An audio clip of a stretched sampler that lies
under a tempo automation clip follows the curve, so its beats stay on the grid; with a loop, with
reverse or as a reversed clip it keeps the project's stored tempo, as notes played from a pattern
do.

![The Amp page: six knobs for the envelope's times and level, the curve and velocity settings, and a drawing of the envelope](images/instrument-sampler-amp.png)

**Amp** is the note's level over time, drawn beside its knobs: **Delay** (the note waits that long
before anything of it plays), attack, **Hold** (how long it stays at its peak), decay, sustain and
release. **Curve** makes the decay and the release exponential (fast at first, then dying away) or
straight lines that arrive exactly on time. A one-shot plays to its end whatever the envelope says.
**Vel > volume** is how much of its velocity a note's level takes: at 0 every note is as loud as the
loudest.

**Filter** is off as it comes. Its kinds are a low-pass at 12 dB an octave, a steeper one at 24 dB
that rounds loud sound off a little, a high-pass, a band-pass and a notch, with a cutoff and a
resonance. **Key track** moves the cutoff with the key (at 1, an octave per octave from the root
key), **Vel > cutoff** makes soft notes darker (up to four octaves), and the filter has an
envelope of its own (attack, decay, sustain, release) that moves the cutoff by up to **Env (oct)**
octaves either way. A held note follows the cutoff and the resonance as you turn or automate them.

**LFO** is one slow wave (sine, triangle, saw, square, or a random level every cycle) that can move
the pitch, the cutoff, the level and the pan at once, each by its own amount. Its rate is in Hz or,
with **Sync**, a length in bars and beats that follows the tempo. **Delay** and **Fade in** let a
note start still and the movement grow. **Start: Per note** begins a cycle with every note;
**With song** takes the place in the cycle from where the song is when the note starts, so every
note of a chord moves together and a bar sounds the same every time it is played or exported.

**Pitch** has the fine tuning in cents, the pitch in semitones, and three things that move a note:
**Env (semis)** starts it that far off its pitch and lets it fall (or rise) into place within
**Env time**, which is what gives a drum hit its drop; **Random (cents)** puts every note a little
off, by its own amount, the same each time the song is played; **Vel > pitch** plays soft notes
lower.

The factory presets (Tight One-Shot, Pad Swell, Plucky, Low-Pass Sweep, Wobble, Pitch Drop, Reverse
Swell, Vibrato Lead, Humanised Hits, Gated Stab) set these pages and leave the sample you have
loaded. Polyphony, portamento, the arpeggiator and echoes are the channel's, in the strip at the
bottom of the window. It reads WAV, AIFF, FLAC, MP3, Ogg Vorbis, AAC/M4A, ALAC and CAF.
[Parameters](_generated/instruments.md#sampler).

## Triple Osc

Three oscillators (sine, triangle, saw, square or noise), each with coarse and fine tuning and a
level, through one envelope and a low-pass filter. [Parameters](_generated/instruments.md#triple-osc).

## Drum Synth

One synthesised drum per channel: kick, snare, clap, closed hat, open hat, tom, rimshot, cowbell or
cymbal, with tune, decay and tone. The drum channels of a new project are Drum Synths.
[Parameters](_generated/instruments.md#drum-synth).

## Pluck

A plucked string with decay and damping. [Parameters](_generated/instruments.md#pluck).

## FM Synth

Two-operator FM: a ratio, an FM amount and an envelope. [Parameters](_generated/instruments.md#fm-synth).

## Super Saw

A stack of detuned saws through a filter and an envelope.
[Parameters](_generated/instruments.md#super-saw).

## Additive

Builds a tone from up to 32 harmonics: how many, how bright, the balance of odd and even ones, a
formant, a stretch of the harmonic series and an envelope on the brightness.
[Parameters](_generated/instruments.md#additive).

## SoundFont Player

Click the bar under **Presets** to load a SoundFont 2 (`.sf2`) file. Open **SoundFont preset** to
choose an instrument by name. The numbers in parentheses give the bank and program. Use the arrow
keys to move through the menu, Enter to choose or Escape to cancel. Click the file name to load
another SoundFont.

The **Preset** knob selects the same instruments in file order. **Envelope** chooses between the
file's envelope and your own. [Parameters](_generated/instruments.md#soundfont-player).

The **SoundFont preset** selector on the display shows the preset playing and lists the presets
the player reaches (the first 256 of the file, as the **Preset** knob does) by bank and program (`000:012`) and name, under a search field that has the keyboard as
the list opens: type part of a name (`piano`), or a bank and program (`128:` for the drum kits of a
General MIDI font), and the list keeps only the presets that match every word. <kbd>Up</kbd>,
<kbd>Down</kbd>, <kbd>Page Up</kbd>, <kbd>Page Down</kbd>, <kbd>Home</kbd> and <kbd>End</kbd> walk
the list, <kbd>Enter</kbd> or a click plays the preset (one undo step; a row reached with
<kbd>Tab</kbd> is the one <kbd>Enter</kbd> plays), and <kbd>Esc</kbd> closes it.

Scripts, the command line and agents reach the same list: `soundfont.presets` lists a channel's
presets (`query` narrows them as the search field does) and `soundfont.preset` chooses one by
`index`, by `bank` and `program`, or by `name`.

## Slicer

Cuts a loop into slices, at equal parts, at its hits or at its markers, and puts one slice on each
key. Its window shows the loop like the Sampler's. *Markers* cuts at the cue points a WAV file holds
(many audio editors and sample packs write them; the audio editor's **To slicer** does too), and at
the hits when the file has none. The keys from C5 up hold 68 slices: a file with more markers than
that plays the rest of the sample, past the 67th marker, as its last slice. Automation curves and
controllers move *Slice at* between Equal parts and Transients only, so the curves and links of
older projects pick what they always picked; Markers is chosen in the Slicer's window. The command *Slices to pattern* (`slicer.toPattern`) writes the
slices into the selected pattern as notes, in order, so the pattern plays the loop and you can
rearrange it. [Parameters](_generated/instruments.md#slicer).

## Wavetable

Scans through one of four wavetables, with an LFO on the position, up to seven unison voices, a
filter and an envelope. [Parameters](_generated/instruments.md#wavetable).

## Bass Line

A one-oscillator bass synth (saw or square) with a resonant filter, an envelope on the filter,
accent and drive. Two things make its lines move. A note struck harder than a velocity of 0.8 is an
accent: louder, with a wider filter sweep, by as much as **Accent** says. A slide note (see
[Piano roll](piano-roll.md)) written over a held note glides it to the slide's pitch. The demo song
After Hours has both in every bar of its bass. [Parameters](_generated/instruments.md#bass-line).

## Drum Machine

A whole synthesised drum kit on one channel. Its eleven pieces lie on the keys from C5 up, in this
order: kick, snare, closed hat, open hat, clap, low tom, mid tom, high tom, rimshot, cowbell,
cymbal; the same again every eleven keys above and below. Write a beat in the
[piano roll](piano-roll.md), one row per piece. A closed hat cuts a ringing open hat off. The knobs
tune the kick, set its decay and that of the hats, shape the snare and add drive.
[Parameters](_generated/instruments.md#drum-machine).

## Drum Pads

A kit of sixteen pads, each with a sample and settings of its own, played from the sixteen keys
from C5 up (pad 1 on C5, pad 16 on D#6; the other keys play nothing). A hit plays the pad's sample
once, whatever the note's length.

![The Drum Pads window: the presets bar, sixteen pads numbered from the bottom left with eight of them loaded, the selected pad's waveform with its start and end, and its knobs](images/instrument-drum-pads.png)

- **Load a sample**: drag an audio file from the [browser](browser.md) onto a pad, or right-click
  the pad and choose **Load…**, or click the empty display beside the pads. A file dropped on the
  kit's row in the channel rack goes to the first pad without one. *Kit from folder*
  (`pads.fromFolder`) fills the pads with the first sixteen audio files of a folder, by name.
- **Play a pad**: press it. The higher on the pad you press, the harder the hit. It plays like a
  key of the typing keyboard, so with Record armed and a pattern playing the hit is recorded. A
  pad lights while a note of it plays. From the keyboard the pads are one <kbd>Tab</kbd> stop: the
  arrows go from pad to pad, and <kbd>Enter</kbd> or <kbd>Space</kbd> strikes the one the keyboard
  is on, as hard as a press on its middle, for as long as the key is held.
- **The selected pad** is the one you touched last: the display beside the pads shows its sample
  and the knobs under them are its settings. Drag the **S** and **E** lines on the display to set
  where the pad starts and ends (with <kbd>Alt</kbd> for fine moves; a double-click puts one back,
  and with the keyboard on one the arrows move it); **Edit** opens the sample in the
  [audio editor](audio-editor.md), and an edit there becomes that pad's sample.
- **A pad's settings**: **Level**, **Pan**, **Tune** in semitones and **Fine** in cents,
  **Start** and **End**, **Attack** and **Decay** in seconds (with the decay all the way up the
  sample rings to its end), **Reverse**, **Choke** and **Mute**.
- **Choke groups**: a hit cuts off whatever still rings of the pads in its choke group (1 to 8),
  itself included, over five milliseconds. Put a closed and an open hat in one group and the
  closed hat stops the open one.
- **The kit's own knobs**: **Kit level**, and **Velocity**, which says how much of a note's
  velocity its level takes (at 0 every hit is as loud as the hardest).
- **Right-click a pad** for **Load…**, **Clear**, **Edit sample…**, **Copy pad**, **Paste pad**
  and **Swap with**. Copying and swapping take the sample and the settings; the notes stay on
  their keys.

In the [piano roll](piano-roll.md) the sixteen keys carry the pads' names (the names of their
files) instead of note names. A note's own pan and fine pitch, and slides, work as on any
instrument; the channel's pitch tunes the whole kit.

Two commands move between a kit and separate channels, each as one undo step. *Split kit into
channels* (`pads.toChannels`) makes a Sampler channel for every loaded pad, under the kit, and
moves that pad's notes to it. *Collect channels into a kit* (`pads.fromChannels`) turns the
selected Sampler channels (sixteen at most) into the pads of one new kit, and their notes into
its hits. The first is also on the kit's right-click menu in the channel rack (**Split kit into
channels**). The second is **Tools ▸ Collect channels into a kit**, and on the right-click menu
of a channel rack row while it is one of two or more selected samplers (**Make a drum kit of the
selected**).

The three factory presets set no samples: they are kits to load your own into, with the third
and fourth pads (where the hats go) in one choke group.
[Parameters](_generated/instruments.md#drum-pads).

## Granular

Plays a cloud of short grains taken from an audio file. Click the bar under the presets to load the
file. **Position** is where in the file the grains come from and **Pos jitter** how far around it
they scatter; **Size** and **Density** set how long a grain is and how many start each second;
**Spread** pans them apart, **Pitch jitter** detunes them, **Reverse** plays a share of them
backwards, and **Window** is the fade of each grain. Automate **Position** and each new note takes
its grains from another place in the file, at the same pitch. It is silent until a file is loaded.
[Parameters](_generated/instruments.md#granular).

![The Granular window: a presets bar, the bar a sample is loaded into, and three rows of knobs](images/instrument-granular.png)

## String Ensemble

A string machine: two ranks of saw or pulse waves (one at pitch, one an octave up, mixed by
**4' level**) through the resonances of an instrument's body (**Body**) and a chorus that turns
one voice into a section (**Ensemble**), with vibrato and a slow attack and release. Play it in chords and let the notes overlap. The demo song Rainy Window uses it for its
pad. [Parameters](_generated/instruments.md#string-ensemble).

![The String Ensemble window: two rows of four knobs and the CHANNEL bar](images/instrument-string-ensemble.png)

## Noise & Tone

A signal generator: white, pink or brown noise, a sine at the key that is played, or a sine that
sweeps from 20 Hz to 20 kHz in **Sweep** seconds. **Level** is in decibels below full scale. Use it
to check speakers, a room or a chain of effects (put a
[Spectrum Analyser](effects.md#stereo-and-metering) after it), or as the noise in a sound: the demo
song Rainy Window holds a note of pink noise under its beat for the hiss of a record.
[Parameters](_generated/instruments.md#noise--tone).

## Piano

An acoustic-style piano for sketching chords and melodies, ready to play as it is added: no
samples, SoundFonts or downloads. Each note is a struck string: a hammer's knock, then a ring that
falls fast and lingers on, growing darker as it fades, the way a held piano note does. Low notes
ring longer than high ones, and a held note ends by itself once it has died away. Play softly and
the notes are quieter and mellower; strike hard and they are louder and brighter.

**Tone** sets how bright a hard note is, **Velocity tone** how much darker a soft note is (at 0
velocity changes only the level), **Hammer** how loud the knock is, **Decay** how long a held
middle C rings (in seconds) and **Release** how long a note takes to fall silent once it is let go,
as the dampers come down. The presets range from a soft felt piano to a bright pop one and a
held-pedal wash. [Parameters](_generated/instruments.md#piano).

## Your own presets

**Save preset…** at the bottom of the PRESETS menu asks for a name and keeps the instrument's (or
the effect's) settings under it. A Sampler, Slicer, Granular or SoundFont Player preset keeps the
file it plays too. Your presets are listed under the factory ones; each opens a small menu:

| Item | What it does |
|---|---|
| Load | Sets the plugin to the preset |
| Rename… | Asks for the new name |
| Delete | Removes the preset from disk |

Saving under a name you have already used asks first (**Replace** or **Cancel**). A name cannot be
that of a factory preset of the same plugin. They also show in the [browser](browser.md)'s
**Presets** folder, marked "(yours)", and in the **Presets** menu of a mixer slot.

Each preset is a small file, `presets/<plugin id>/<name>.json` in the
[user data folder](troubleshooting.md), so they can be copied to another machine. One written by
an older or newer LoopCraft still loads: values are brought into range and settings this version
does not know are passed over.

## Known limits

- This page describes the built-in instruments only. In the desktop app, instruments installed on
  your computer are added from the Add menu, under **Installed**, or from the plugin picker
  (<kbd>F8</kbd>), under **Installed instruments**: CLAP instruments, and VST3 ones on Windows,
  Linux and FreeBSD (a VST3 bundle does not load on macOS).
- The Drum Pads have no samples of their own: LoopCraft ships none. A pad's attack and decay are
  left behind when a kit is split into Sampler channels, and every pad plays through the kit's
  mixer track.
- The Drum Pads were checked by tests and on screen, with samples made for the purpose; not by ear.
- A preset keeps the path of its sample, not the audio: move the file and the preset loads without it.
- The Granular was opened and set for this manual without a file loaded.
- A knob's value is shown as a plain number, in the unit its name gives.
- The SoundFont Player was not tried with a file for this manual; it has no modulators or filters.
- Under automation, or turned by hand, the knobs of the Triple Osc, Bass Line, FM and SuperSaw and the Wavetable's position, LFO and filter move inside a held note (once per audio block), as does the channel pitch for those instruments. The other instruments' knobs, and envelope times everywhere, move from note to note.
- The instruments were checked by setting and reading their parameters, not by ear.
