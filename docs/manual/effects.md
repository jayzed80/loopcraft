# Effects

What you can do here: load any of the thirty-three built-in effects into a slot of a
[mixer](mixer.md) track, set it with its knobs or a factory preset, and automate it.

Click an empty slot of the selected mixer track and pick the effect, or drag one from the
[browser](browser.md) onto a strip. Its window opens as it is added; click the loaded slot to open
it again. The window works like
an [instrument window](instruments.md#the-instrument-window): a presets bar, knobs to drag, boxes to
click, and a right-click on any knob for an automation clip or a controller link.

The exact parameters, ranges and defaults of each effect are in the generated
[effect parameter tables](_generated/effects.md).

## Space and echo

| Effect | What it is |
|---|---|
| [Reverb](_generated/effects.md#reverb) | Room size, damping, wet and dry levels |
| [Convolution Reverb](_generated/effects.md#convolution-reverb) | Synthesised rooms, halls, plates and springs, or an impulse response from an audio file, with size, decay, pre-delay and low and high cuts. A change of space, size or decay fades to the new response in a twentieth of a second; the mix is how much goes in, so turning it down lets the tail ring out |
| [Delay](_generated/effects.md#delay) | Echo with feedback, optionally ping-pong between the sides |

### Impulse responses from files

The Convolution Reverb can play a recorded space instead of a synthesised one. In its window, click
the display under the presets and choose an audio file, or drag an audio file from the browser and
let go over the display. Right-click the display to go back to the synthesised space. Loading an
impulse response from a file is in the desktop app; the web app plays the synthesised spaces.

- A mono file plays on both sides; a stereo file keeps its own balance between them, and a silent
  side stays silent.
- The file is resampled to the output rate and cut at **Decay** (at most 4 seconds), fading out
  over the last tenth. **Pre-delay**, the low and high cuts and the mix work on it as on a
  synthesised space; **Space** and **Size** apply only to the synthesised one. A Decay that ends
  before the first sound in the file leaves the reverb silent until you lengthen it.
- The file travels with the project like a sampler's: a zipped package carries it, and a saved
  mixer track state (`.loopmix`) points to it.
- A file that is missing, cannot be read, holds only silence, has a sample rate outside 4 to
  384 kHz or cannot be resampled to the output rate is reported in the hint bar when it is loaded or the project or track state opens, the
  display says the synthesised space plays, and the reverb plays it instead.
- The audio editor does not apply effects to audio at a sample rate outside 4 to 384 kHz, nor a
  Convolution Reverb whose file is at a rate too far from the audio's to resample it to (a
  384 kHz response on 4 kHz audio, say).

## Tone

| Effect | What it is |
|---|---|
| [Equalizer](_generated/effects.md#equalizer) | Three bands: low, a movable mid, high |
| [Parametric EQ](_generated/effects.md#parametric-eq) | Five bands, each with frequency, gain and Q |
| [Filter](_generated/effects.md#filter) | Low pass, high pass or band pass with resonance |

The Parametric EQ draws its curve. Drag a band's dot for frequency and gain; turn the wheel over it
for Q.

![The Parametric EQ window with its curve and five band dots](images/effect-parametric-eq.png)

## Dynamics

| Effect | What it is |
|---|---|
| [Compressor](_generated/effects.md#compressor) | Threshold, ratio, attack, release, make-up gain. **Detector: Sidechain** makes it listen to a [sidechain send](mixer.md#routing-sends-and-sidechain) |
| [Multiband Compressor](_generated/effects.md#multiband-compressor) | Three bands with their own threshold, ratio and gain, and two movable crossovers |
| [Noise Gate](_generated/effects.md#noise-gate) | Closes below a threshold; can also be keyed from a sidechain |
| [Transient Shaper](_generated/effects.md#transient-shaper) | More or less attack and sustain |
| [Limiter](_generated/effects.md#limiter) | Gain into a ceiling |
| [Maximizer](_generated/effects.md#maximizer) | Gain into a ceiling with a release time: the last effect on the master, to bring a mix up to its loudness |
| [Peak Controller](_generated/effects.md#peak-controller) | Follows the level of its track and moves a knob or fader of your choice with it |
| [Envelope Controller](_generated/effects.md#envelope-controller) | Runs an envelope on every note of a channel or of the pattern and moves a knob or fader of your choice with it |

### Look-ahead

With **Look-ahead** at 0 the Maximizer acts on a peak as it arrives: nothing is delayed, the gain
steps down, and a peak between two samples can pass the ceiling for a few samples. Turn it up
(5 ms is a good start; the presets **Clean Look-Ahead** and **Loud Look-Ahead** use it) and the
Maximizer delays the sound by that long and has its gain glide down before the peak arrives:
less distortion, and fewer true peaks over the ceiling. The Maximizer estimates peaks between
samples from a short stretch of sound, so it can read high-frequency crests low even on steady
tones. For example, with 5 ms of look-ahead, an 80 ms release and a −1 dB ceiling, a full-scale
17.64 kHz sine at a 44.1 kHz sample rate went about 0.44 dB over the ceiling at +6 dB gain.
A short, bright burst went about 0.47 dB over at the same settings, and broadband noise went
about 2.6 dB over at +12 dB gain.

The headroom you need depends on the signal. If the finished file must meet a true-peak limit,
set the ceiling below that limit and measure the export with an independent true-peak meter.
The built-in Loudness Meter reads true peak through the BS.1770 Annex 2 filter, so it shows these
overshoots, but that filter reads a peak between samples a little low: steady tones up to 20 kHz
by up to 0.3 dB, and a short burst near 20 kHz by up to 0.8 dB. If the export exceeds the limit,
lower the ceiling, export again and remeasure.

The mixer makes up for the delay. Every other track, send and sidechain key is held back by the same
amount, so everything still sounds together, and an exported file starts where the song starts.
While you play, you hear the song that much later than the playhead shows it.

### Peak Controller

The Peak Controller changes nothing about the sound of its track. It follows the track's level and
moves one control somewhere else with it, for example the fader of a pad, down on every kick.

1. Load it on the track to listen to (the kick's).
2. Click **Link to…** in its window. The row reads **Move a knob or fader**.
3. Move the control it should drive: a mixer fader or pan, a send knob, a channel's volume or pan,
   or any knob of an instrument or effect. The row now names it.

**Base** is where the linked control stands while the track is silent, and **Amount** how far a
full-level sound moves it from there: negative moves it down (ducking), positive up. Both are on
the control's own scale from 0 to 1, where 0.8 is 0 dB on a mixer fader. **Attack** and **Release**
set how fast it follows the level up and down. **Mute** silences the track's own sound after the
controller has heard it, for a track that is only there to drive something.

Click **Link to…** again to stop waiting; right-click it to remove the link. While a controller is
linked, it sets that control: moving the control by hand changes the stored value, which you hear
again when the controller is switched off or unlinked. The link follows the controller and its
target when effects or mixer tracks are moved, and is cleared when the target is deleted.

A copy of the track (**Copy state to**) and a saved track state (`.loopmix`) keep the link: the
copy, or the state wherever you load it, drives the same control, named by its mixer track and slot
or its channel. A link that drove one of the effects a copy or a state replaces goes with that effect.
When a state is loaded into a project that has no such control (another project with fewer tracks
or channels), the controller loads unlinked and the hint bar says so.

### Envelope Controller

The Envelope Controller changes nothing about the sound of its track either. Each note that
triggers it starts an envelope, and the envelope moves one control somewhere else: a filter that
opens on every note of a bass line, or a pad's fader that swells with each chord.

Load it on any mixer track and link it with **Link to…** as you link a Peak Controller. **Trigger**
chooses which notes start it: **Pattern** takes every note that plays, **Channel** only the notes of
the channel picked under **Channel**. Click it for the channel rack's channels by number and name, or
**None** (a long list scrolls); right-click it, as any knob, to automate it or link a controller to
it. Commands and scripts set the same channel by its number in the rack, counting from 1, with
0 for none, up to the last row a rack holds (16,777,216 channels). The choice follows its channel
when channels are added, cloned, moved or deleted, even while its notes play, and becomes **None**
when that channel is deleted. So do the points of an automation clip of **Channel**. Between two
points, a clip passes the rows that lie between them in the rack as it is now; set the first
point's curve to **Hold** to keep its channel until the next point. An LFO on such a clip, or a
controller linked to **Channel**, also picks rack rows by number. Notes you play on the
keyboard trigger it too, and a key you let go ends every note it played, a layer's, a transposed
channel's or an arpeggio's step. In a performance, stopping a clip ends what its notes hold of the
envelope.

On each note the envelope rises in a straight line to the top in the time **Attack** sets, then
falls towards **Sustain** and stays there while the note is held, and once every triggering note
is let go falls back towards the bottom. Those two falls are curves that slow as they arrive:
**Decay** and **Release** set how fast they fall, not how long they take. After the time either one
shows, about a third of the way (37 percent) is still to go; after three times as long, a twentieth;
after five times as long, the fall is all but done. For a pluck or a duck that is back within a beat,
set Decay or Release to a fifth of the beat or less. A note that starts while the envelope is still
moving starts it again from where it is. A note that is already held when the controller begins to
listen (it is added, or set to another channel) neither opens it nor holds it: the next note that
starts opens it, and it holds only while notes it heard start are held.
**Base** is where the linked control stands with no note playing, and **Amount** how far the top of
the envelope moves it from there, down when negative. The presets **Filter Pluck**, **Chord Swell**,
**Note Duck** and **Gate** are starting points.

## Colour

| Effect | What it is |
|---|---|
| [Distortion](_generated/effects.md#distortion) | Soft, tube or hard curves with drive, tone and mix |
| [Bitcrusher](_generated/effects.md#bitcrusher) | Fewer bits and a lower sample rate |
| [Ring Modulator](_generated/effects.md#ring-modulator) | Multiplies the signal by a tone |
| [Lo-Fi](_generated/effects.md#lo-fi) | The wear of tape and vinyl: wow, flutter, saturation, a narrower band, hiss and crackle |

Lo-Fi's **Wow** and **Flutter** make the pitch wander slowly and quiver; **Bandwidth** is the top of
the band that is passed on; **Hiss** and **Crackle** add the noise of the medium. **Age** is one
knob for wear: it adds to all of them and narrows the band. A little on one track (the keys of the
demo song Rainy Window) does more than a lot on the master.

The hiss and the crackle are the sound of the tape or record running, so in the mixer they play
along with the song: they come in as you press play and stop when you stop, and with the transport
stopped only the wear on what comes in is heard (to audition them, play the song or pattern). A
Lo-Fi with smart disable on wakes as the song starts, even on a track nothing plays into. Applied to
a selection in the audio editor, the tape runs for the whole render: the hiss and crackle are there.

![The Lo-Fi window: wow, flutter, saturation and bandwidth above hiss, crackle, age and mix](images/effect-lo-fi.png)

## Movement

| Effect | What it is |
|---|---|
| [Chorus](_generated/effects.md#chorus), [Flanger](_generated/effects.md#flanger), [Phaser](_generated/effects.md#phaser) | Rate, depth and mix; the flanger and phaser add feedback |
| [Vibrato](_generated/effects.md#vibrato) | Pitch wobble |
| [Tremolo](_generated/effects.md#tremolo) | Level wobble, or auto-pan |
| [Auto-Pan](_generated/effects.md#auto-pan) | Moves the sound from side to side, free or in time with the tempo |

## Rhythm

| Effect | What it is |
|---|---|
| [Volume Shaper](_generated/effects.md#volume-shaper) | Moves the level along a curve in time with the song: ducks, gates, trance gates, saws and a tremolo |
| [Stutter](_generated/effects.md#stutter) | Repeats the last slice, plays it backwards, or slows the sound to a halt like a tape |

The Volume Shaper follows the song position, not the notes, so it stays in time wherever playback
starts. Pick a **Shape** and the **Length** of one pass of it (a quarter of a bar to four bars);
**Depth** is how far the level drops, **Smooth** takes the click out of a gate, and **Phase** moves
the curve against the bar. **Duck soft** at **1/4 bar** is the pump of a sidechained compressor
without a sidechain: the pad of the demo song After Hours is set like this.

![The Volume Shaper window set to Duck soft, a quarter of a bar long](images/effect-volume-shaper.png)

The Stutter does nothing until **Hold** is on. To switch it in time with the song, click **Hold**
on and off again, choose **Add ▸ Automation for last tweaked parameter**, and draw the clip up
where the stutter should happen (see [Automation](automation.md)).
**Mode** chooses between repeating the slice, a tape stop over **Stop time** seconds and playing
the slice backwards; **Slice** is its length, from a thirty-second note to a bar; **Repeats** is
how often it plays before the sound comes back (0: for as long as Hold is on).

## Voice

| Effect | What it is |
|---|---|
| [Vocoder](_generated/effects.md#vocoder) | Lays the moving spectrum of the track's own sound over a carrier, in 8, 16 or 24 bands |
| [Vowel Filter](_generated/effects.md#vowel-filter) | A filter that says A, E, I, O and U, and everything between them |

Put the Vocoder on the track with the voice or the drums (the modulator). The carrier is what a
[sidechain send](mixer.md#routing-sends-and-sidechain) brings to that track, a pad or a chord for
instance; while nothing arrives there it uses a carrier of its own, a saw at **Saw key** or noise.
**Highs through** passes the consonants on so that words stay clear.

The Vowel Filter's **Vowel** knob goes from A to U; its LFO or the level of the sound
(**Envelope**) can move it for a talking sweep.

## Pitch

| Effect | What it is |
|---|---|
| [Pitch Shifter](_generated/effects.md#pitch-shifter) | Semitones and cents, with a mix for harmonies. Its grains start in step with the sound, so a steady note stays whole and on pitch |
| [Frequency Shifter](_generated/effects.md#frequency-shifter) | Moves every frequency by the same number of hertz |

## Stereo and metering

| Effect | What it is |
|---|---|
| [Stereo Imager](_generated/effects.md#stereo-imager) | Width, pan, phase inversion per side, mono below a frequency, swap sides |
| [Spectrum Analyser](_generated/effects.md#spectrum-analyser) | Shows the spectrum of what passes through |
| [Loudness Meter](_generated/effects.md#loudness-meter) | Momentary, short-term and integrated loudness in LUFS, and the true peak |
| [Tuner](_generated/effects.md#tuner) | The pitch of what passes through: frequency, nearest note and cents off it |

### Loudness Meter and Tuner

Neither changes the sound. Put the Loudness Meter last on the master and play the song from its
start: **Integrated** is the loudness of everything played since, and the line under the readings
says how far that is from **Target** (-14 LUFS unless you change it). **True peak** is the highest
peak between the samples; keep it under 0 dB.

![The Loudness Meter window: four readings and the distance from the target](images/effect-loudness-meter.png)

The Tuner reads one note at a time: put it on the track of a single instrument or a recorded take.
The dot is in the middle when the note is in tune. **A (Hz)** sets the reference pitch, 440 unless
you change it.

![The Tuner window reading D3, in tune](images/effect-tuner.png)

## Installed effects

CLAP and VST3 effects installed on your computer load into mixer slots like the built-in ones. Each
is told the song's tempo, time signature and position and whether it is playing, so a synced delay,
an LFO or a volume ducker keeps time with the song: change the tempo, or let a tempo automation clip
change it, and its beat follows. While the transport is stopped or counting in, it is told the song
stands still. While song playback loops over a loop region, it is told the region too, so a looper,
a sequencer or an arpeggiator can go round with it.

## Known limits

- A Peak or Envelope Controller drives one control, and not the tempo. Its target follows the level
  or the envelope one audio block late (a few milliseconds), and an automation clip or another
  controller that moves its Base or Amount takes effect a block late too. Switched off, by hand, by
  an automation clip or by another controller, a controller leaves its target as the target is
  stored or automated from the next block on, and switched on it drives it again from the next block.
  An Envelope Controller that is switched off still follows its notes, so switched back on it
  drives its target from where its envelope has got to in the meantime.
- An Envelope Controller is not triggered by audio clips.
- A Peak or Envelope Controller's link in a saved track state names its target as the project it
  was saved from knows it (a mixer track and slot, or a channel), so loaded into another project it
  drives whatever that names there.
- Automating a Maximizer's look-ahead or its on/off switch moves its track out of time with the
  others while the automation plays. A Maximizer with look-ahead placed before a sidechained
  Compressor on the same track makes the compressor react early by the look-ahead.
- Applied to a selection in the audio editor, an installed effect is told the song stands still at
  the start, with no loop region.
- An impulse response file is cut at the Decay setting, so the reverb plays at most its first
  4 seconds.
- The Stutter was given its automation clip for this manual but not played under it, and the
  Vocoder was not tried with a carrier from a sidechain send.
- The effects were checked by loading them and setting their parameters, not by ear. The look-ahead,
  the delay compensation and the Peak and Envelope Controllers were checked by measuring rendered audio.
