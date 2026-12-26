<p align="center">
  <a href="https://getartcraft.com/">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/brand/artcraft-logo-white.png">
      <img alt="ArtCraft" src="docs/brand/artcraft-logo.png" width="200">
    </picture>
  </a>
</p>


<p align="center">
  <img src="assets/app-icon/hicolor/256x256/apps/ai.storyteller.loopcraft.png" width="128" height="128" alt="LoopCraft icon: an engraved woodpecker on a purple tile">
</p>

<h1 align="center">LoopCraft</h1>

<p align="center">
  <b>Beats, patterns and songs; an open-source, pattern-based music workstation, built in pure Rust.</b>
</p>

<p align="center">
  A fast, open-source way to write, arrange and mix music. It runs natively on
  macOS, Windows, Linux and FreeBSD, and in the browser via WebAssembly. Built by the ArtCraft team.
</p>

<p align="center">
  <img alt="Status: early alpha" src="https://img.shields.io/badge/status-early%20alpha-8b5cf6?style=flat-square">
  <img alt="Written in pure Rust" src="https://img.shields.io/badge/pure-Rust-b83a24?style=flat-square&logo=rust&logoColor=white">
  <img alt="Runs on macOS, Windows, Linux, FreeBSD and the web" src="https://img.shields.io/badge/runs%20on-macOS%20%C2%B7%20Windows%20%C2%B7%20Linux%20%C2%B7%20FreeBSD%20%C2%B7%20Web-555555?style=flat-square">
  <img alt="MCP server for agents" src="https://img.shields.io/badge/agents-MCP%20server-555555?style=flat-square">
  <img alt="License: MIT OR Apache-2.0" src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-555555?style=flat-square">
  <br>
  <a href="https://sonarcloud.io/project/overview?id=storytold_loopcraft"><img alt="Scanned by SonarCloud" src="https://img.shields.io/badge/Scanned_by-SonarCloud-4b9fd5?style=flat-square&logo=sonarqubecloud&logoColor=white"></a>
  <a href="https://coderabbit.ai"><img alt="Reviewed by CodeRabbit" src="https://img.shields.io/coderabbit/prs/github/storytold/loopcraft?style=flat-square&label=Reviewed%20by%20CodeRabbit&logo=coderabbit"></a>
</p>

<p align="center">
  <a href="https://discord.gg/artcraft"><img alt="Join the ArtCraft community on Discord" src="https://img.shields.io/badge/Join%20us%20on%20Discord-5865F2?style=for-the-badge&logo=discord&logoColor=white" height="40"></a>
</p>

<p align="center">
  <a href="https://getartcraft.com/apps/loopcraft"><b>LoopCraft on getartcraft.com</b></a> ·
  <a href="https://getartcraft.com/">ArtCraft</a> ·
  <a href="https://getartcraft.com/apps">All Crafting Apps</a>
</p>

<br>

<p align="center">
  <img src="docs/images/loopcraft-hero.png" alt="LoopCraft with its demo song open: the browser on the left, the playlist with coloured pattern clips across fourteen bars under its song overview, and on the right the channel rack with its step sequencer over the mixer" width="100%">
  <br><sub><b>First Light</b>: every sound in it is synthesised by LoopCraft, and there isn't a sample in the file · <code>loopcraft --demo</code></sub>
</p>

> [!NOTE]
> **ArtCraft is a community of artists from all walks of life.** Digital, generative, music,
> games &mdash; if you make things, you're one of us. **[Come say hi on Discord](https://discord.gg/artcraft).**

<p align="center">
  <a href="#a-look-around">A look around</a> ·
  <a href="#made-in-loopcraft">Made in LoopCraft</a> ·
  <a href="#why-loopcraft">Why LoopCraft</a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="#status">Status</a> ·
  <a href="#downloads">Downloads</a> ·
  <a href="#the-crafting-apps">The Crafting Apps</a> ·
  <a href="#license-and-credits">License</a>
</p>

## A look around

<table>
<tr>
<td width="50%" valign="top">
  <img src="docs/images/piano-roll.png" alt="The piano roll showing the lead melody as green notes on a grid beside a piano keyboard, with a velocity lane underneath, beside the channel rack and the mixer" width="100%">
  <p align="center"><sub><b>Piano roll</b>: notes shaded by velocity; drag the stems in the lane below to change it</sub></p>
</td>
<td width="50%" valign="top">
  <img src="docs/images/instrument-and-mixer.png" alt="The Triple Osc instrument editor, a grid of knobs for three oscillators, an envelope and a filter, floating over the playlist beside the channel rack and the mixer" width="100%">
  <p align="center"><sub><b>Instruments and mixer</b>: every instrument and effect opens as a panel of knobs</sub></p>
</td>
</tr>
<tr>
<td colspan="2" valign="top">
  <img src="docs/images/light-theme.png" alt="LoopCraft in its light theme: the same tiled desk on cool light grey panels with dark lettering and a violet accent" width="100%">
  <p align="center"><sub><b>Three themes</b>: Charcoal by default, Dark for late nights, Light for bright rooms · Options ▸ Theme settings</sub></p>
</td>
</tr>
</table>

## Made in LoopCraft

Four demo songs come with the app, each an original composition written for it and played only by
LoopCraft's own instruments and effects. Open them from **File ▸ Demo songs**, or render one without a
window: `loopcraft-cli render --demo <name> -o song.wav`.

| Song | Style | Open it with |
|---|---|---|
| **First Light** | Electronic at 126 BPM, Am–F–C–G | `--demo` |
| **After Hours** | House | `--demo after-hours` |
| **Rainy Window** | A swung lo-fi beat | `--demo rainy-window` |
| **Tide Pools** | Ambient, in 6/8 | `--demo tide-pools` |

## Why LoopCraft

- **Familiar.** The pattern-based way of making music: a channel rack with a step sequencer, a piano
  roll, a playlist to arrange patterns, audio and automation, and a mixer. The windows, menus and
  shortcuts are where you expect them.
- **Real-time.** One renderer serves playback and export, so what you hear is what you export; once it
  is warm the audio thread neither waits nor allocates, and the performance monitor shows it.
- **Robust.** A damaged project, a missing sample or a hostile file is an error you can act on, never a
  crash; undo covers everything, and unsaved work comes back after a crash.
- **Open.** A documented JSON project format, WAV, FLAC, MP3 and OGG export, MIDI in and out, zipped project
  packages, and every common audio format on import.
- **Agent-native.** Every menu item and control can be driven over a JSON control channel and an
  **MCP server**, so Claude and other agents can write, arrange and mix the way a person does.
- **Everywhere.** One codebase for the desktop apps and the same interface in the browser.

## Quick start

You need [Rust](https://rustup.rs/) 1.95 or newer; on Linux also the ALSA development package
(`libasound2-dev` on Debian and Ubuntu).

```sh
git clone https://github.com/storytold/loopcraft
cd loopcraft

cargo run --release -p loopcraft -- --demo                          # desktop app, with the demo song
cargo run --release -p loopcraft -- --demo --control 9878           # + JSON control channel (prints its token)
cargo run --release -p loopcraft-cli -- render --demo -o first-light.wav   # render without a window
cargo run --release -p loopcraft-cli -- mcp                         # MCP server (stdio)
cd apps/loopcraft-web && trunk build --release                      # web build (docs/web.md)
cargo xtask ci                                                      # fmt, clippy, tests, layering, assets, wasm, parity
```

Press <kbd>Space</kbd> to play. A few keys worth knowing: <kbd>F5</kbd> playlist, <kbd>F6</kbd> channel
rack, <kbd>F7</kbd> piano roll, <kbd>F9</kbd> mixer, <kbd>L</kbd> to switch between playing the pattern
and the song, <kbd>Ctrl</kbd>+<kbd>Z</kbd> to undo. The bar at the top left says what the thing under
your pointer does, and the [user manual](docs/manual/README.md) goes through every window, starting with
a first beat in ten minutes.

Names typed in other scripts (Japanese, Chinese, Korean, Arabic, Hebrew, Thai and more) need the shared
[craft-fonts](https://github.com/storytold/craft-fonts), an optional build input that desktop releases
always include: `CRAFT_FONTS_DIR="$PWD/../craft-fonts" cargo run --release -p loopcraft -- --demo` (an absolute path).

### Use it from Claude Code and other agents

Register the MCP server with Claude Code:

```sh
claude mcp add loopcraft -- /path/to/loopcraft-cli mcp
```

Everything LoopCraft can do is a command with an id, and every control on screen has a name, so an agent
works it four ways that share one command set:

- **MCP.** An agent lists the commands, makes a beat, inspects the result as JSON and renders it. Bridged
  to the running app, it can also find controls, click, drag, type and take screenshots.
- **Command line.** `loopcraft-cli run -c 'channel.step {"channel": 0, "step": 4}' --save beat` runs
  commands on a project file; `render`, `info` and `convert` do what they say.
- **Scripts.** A `.loopscript` file is those commands a line, with variables, repeats and `stop if`; it
  runs whole or not at all, usually as one undo step. **Tools ▸ Scripts ▸ Record macro** writes one from what
  you do ([manual](docs/manual/scripts.md)).
- **Control channel.** `loopcraft --control 9878` accepts JSON requests on localhost, including
  synthetic mouse and keyboard input. Every connection signs in with the control token: the app
  prints the one it generated, `--control-token-file <file>` (or `--control-token`) fixes one, and
  `loopcraft-cli control 9878 <method> --control-token-file <file>` signs in with it.

A test in the repository has an MCP client write a four-bar beat with a bassline, arrange it, check its
own work and export it, using nothing but MCP. The details are in [`docs/agents.md`](docs/agents.md).

## Status

LoopCraft is under active development. [**ROADMAP.md**](ROADMAP.md) has the milestones and our estimate
of the distance; [`docs/parity.md`](docs/parity.md) is a generated list of which menu actions exist.

**Where we are: early alpha.** LoopCraft covers the core loop of making a track and a fair amount around
it, which is still a modest part of what a mature workstation does. This is what works today; every
window is covered step by step in the [user manual](docs/manual/README.md).

### Write

- **Step sequencer.** Program drums in the channel rack: up to four bars a row, swing, step fills,
  rotate and randomise, and a graph editor for each step's velocity, pan, pitch and shift. Mute, solo,
  route, colour, clone, layer or group channels, one at a time or several together.
- **Channel settings.** Cut groups (a closed hat chokes the open one), mono with portamento, a
  polyphony limit, an arpeggiator, note echoes, time shift, transpose, key range and velocity response.
- **Piano roll.** Draw, paint, slice and select; stamp chords and scale runs; quantise, strum, chop,
  arpeggiate, humanise and more from the Tools menu. Slide notes, a scale to snap to, ghost notes from
  other channels, and velocity, pan and fine pitch per note in the lane below.
- **Play it in.** The computer keyboard is a two-octave piano; MIDI keyboards and the on-screen Touch
  controller play too. Record notes into the looping pattern with a metronome, count-in and step entry,
  and link any knob or fader to your MIDI controller with a right-click.
- **Record audio.** Takes from your input device land in the playlist where they were played,
  corrected for latency, with punch in and out, a take per loop pass, input monitoring and armed tracks.

### Arrange and perform

- **Playlist.** Place pattern, audio and automation clips; move, resize, copy, slice and mute them;
  insert or delete time; loop a region. Markers, time signature and tempo changes along the song, an
  overview bar to scroll and zoom, middle-button drag to pan (with Ctrl it sets the track's height,
  with Alt it zooms in time), track heights you set with Alt+wheel, and track groups that fold away
  and mute together.
- **Audio clips.** Gain, fades (straight, equal power or S-curve), reverse, pitch, time-stretch, crossfades, slip editing,
  chopping at transients and stripping silence.
- **Automation.** An automation clip for any fader, knob, send, effect switch, note setting or the
  tempo, and for the parameters an installed CLAP or VST3 plugin lets a host automate. Draw curves with six shapes, add an LFO on top, or record your moves while the song plays.
- **Performance mode.** Turn the playlist into pads: launch clips on the beat or bar, fire whole
  scenes, play from a MIDI controller, and record the jam back into the arrangement.

### Sound

- **Sixteen instruments.** A sampler with regions and time-stretch, a three-oscillator synth, drum
  synth, bass line, drum machine, drum pads for your own samples, plucked string, FM, super saw,
  wavetable, additive, SoundFont 2 player, slicer, granular, string ensemble and a test tone generator.
- **Thirty-three effects**, each with factory presets: reverbs (including convolution), delays, EQs,
  compressors (multiband and sidechain), gate, limiter and maximizer, distortion, modulation, pitch and
  frequency shifters, stutter, vocoder, lo-fi, a stereo imager, plus a spectrum analyser, loudness
  meter and tuner.
- **Your own plugins.** CLAP and VST3 instruments and effects installed on your computer are listed in the plugin
  picker, play in channels and mixer slots, keep their settings in the project and open their own editors.
  They are told the song's tempo, time signature, position and whether it plays, so synced delays, LFOs,
  duckers and arpeggiators keep time with it.
  Options ▸ Manage plugins adds folders of your own, hides or stars plugins and looks again; each plugin file
  is opened by a process of its own, so one that crashes is only left out.
- **Mixer.** A master and as many insert tracks as you need, up to 25 effect slots each, sends, sidechains
  and delay compensation. Meters with peak hold, master volume and pitch, and track states saved to files.
- **Audio editor.** Cut, copy, paste, fade, normalise (peak or LUFS), time-stretch, pitch-shift, repair
  clicks, draw a gain envelope, and run any effect over a selection, as a waveform or a spectrogram.
  Your original files are never changed.

### Files and the app

- **Projects.** Start from the welcome window, six templates or four demo songs. Save, reopen, or pack a
  project with its samples into one zip. Undo everything, jump anywhere in the history, and get unsaved
  work back after a crash.
- **Import and export.** WAV, FLAC, MP3 and OGG (rendered by the same code as playback), stems per track or
  channel, and MIDI both ways. Exports run in the background while you keep working. Freeze tracks,
  consolidate clips, and render patterns to audio.
- **Browser.** Add your own folders, preview files with a click, drag sounds, instruments and effects
  where you want them, star favourites, tag files and search everything. The sampler reads WAV, AIFF,
  FLAC, MP3, Ogg Vorbis, AAC/M4A, ALAC and CAF.
- **Look and layout.** Three themes (Charcoal, Dark and Light), interface scale, trimmable toolbars, and
  a tiled desk whose windows float from their title bars, or a layout where windows float over the workspace.
- **Keyboard and screen readers.** Tab, the arrows and Ctrl+F6 reach every control; every control tells
  a screen reader its role, name and value. High contrast, reduce motion and interface scale follow the
  system's own settings, or are set in the settings ([`docs/accessibility.md`](docs/accessibility.md)).

**What's missing:** many more instruments and effects, MIDI controller links to installed plugins' parameters, signed
installers and a hosted web app. If something on that list matters to you, [tell us](https://discord.gg/artcraft):
it changes what we build next.

**Workspace:** `crates/{dsp, midi, project, audio, audiofile, engine, automation, plugins, ui-egui}` and
`apps/{loopcraft, loopcraft-cli, loopcraft-web}`. The egui frontend is its own crate, so the interface
can be swapped without touching the engine ([`docs/architecture.md`](docs/architecture.md)).

Agent and contributor rules (clean-room, the asset policy, no panics in shipped code, quality gates) are
in [`AGENTS.md`](AGENTS.md). Every bundled asset is listed with its licence in [`ATTRIBUTION.md`](ATTRIBUTION.md).

## Downloads

**New to LoopCraft?** Download it from the [LoopCraft page on getartcraft.com](https://getartcraft.com/apps/loopcraft). That's the easiest way to install it.

**Want a specific build or format?** On GitHub, the [latest release](https://github.com/storytold/loopcraft/releases/latest) has every build listed below, and [all releases](https://github.com/storytold/loopcraft/releases) has earlier versions and their notes. `<ver>` in the file names is the version number, and `SHA256SUMS.txt` lists a checksum for every file.

### Windows

| Build | Installer | Portable |
|---|---|---|
| x64 (64-bit Intel/AMD) | `loopcraft-<ver>-windows-x64.msi` | `loopcraft-<ver>-windows-x64-portable.zip` |
| arm64 (Snapdragon and other ARM PCs) | `loopcraft-<ver>-windows-arm64.msi` | `loopcraft-<ver>-windows-arm64-portable.zip` |
| x86 (32-bit) | `loopcraft-<ver>-windows-x86.msi` | `loopcraft-<ver>-windows-x86-portable.zip` |

The installers aren't code-signed yet, so Windows asks before the first launch.

### macOS

Choose `aarch64` for Apple silicon or `x86_64` for Intel wherever the filename uses `<arch>`. The `universal` download runs on either Mac.

| Build | File | Notes |
|---|---|---|
| App, Apple silicon or Intel | `loopcraft-<ver>-macos-<arch>.dmg` | Not notarized yet: right-click ▸ Open the first time |
| Command-line tool, Apple silicon or Intel | `loopcraft-cli-<ver>-macos-<arch>.zip` | |

### Linux

| Format | x86_64 | aarch64 (ARM64) | Notes |
|---|---|---|---|
| AppImage | `loopcraft-<ver>-linux-x86_64.AppImage` | `loopcraft-<ver>-linux-aarch64.AppImage` | Runs anywhere |
| Flatpak | `loopcraft-<ver>-linux-x86_64.flatpak` | `loopcraft-<ver>-linux-aarch64.flatpak` | Sandboxed; `flatpak install --user <file>` |
| Debian/Ubuntu | `loopcraft-<ver>-linux-x86_64.deb` | `loopcraft-<ver>-linux-aarch64.deb` | |
| Fedora/RHEL/openSUSE | `loopcraft-<ver>-linux-x86_64.rpm` | `loopcraft-<ver>-linux-aarch64.rpm` | |
| Tarball | `loopcraft-<ver>-linux-x86_64.tar.gz` | `loopcraft-<ver>-linux-aarch64.tar.gz` | Unpack anywhere |

### FreeBSD

| Format | x86_64 | aarch64 (ARM64) | Notes |
|---|---|---|---|
| Package | `loopcraft-<ver>-freebsd-x86_64.pkg` | `loopcraft-<ver>-freebsd-aarch64.pkg` | FreeBSD 15 |
| Tarball | `loopcraft-<ver>-freebsd-x86_64.tar.gz` | `loopcraft-<ver>-freebsd-aarch64.tar.gz` | A `/usr/local`-style tree |

### Web (WebAssembly)

| Build | File | Notes |
|---|---|---|
| Static site | `loopcraft-web-<ver>.zip` | Runs in a modern browser; host it on any static server |

## The Crafting Apps

LoopCraft is one of the **Crafting Apps**: free, open-source creative tools from the
[ArtCraft](https://getartcraft.com/) team, each written from scratch in Rust and each able to
stand on its own.

| | App | What it's for | Code | Learn more |
|:-:|---|---|---|---|
| <img src="assets/app-icon/hicolor/64x64/apps/ai.storyteller.loopcraft.png" alt="" width="32" height="32"> | **LoopCraft** | **Beats, patterns and songs · you are here** | [GitHub](https://github.com/storytold/loopcraft) |  |
| <img src="https://raw.githubusercontent.com/storytold/photocraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.photocraft.png" alt="" width="32" height="32"> | **PhotoCraft** | Image editing: layers, masks, type and real PSD files | [GitHub](https://github.com/storytold/photocraft) | [Website](https://getartcraft.com/apps/photocraft) |
| <img src="https://raw.githubusercontent.com/storytold/vectorcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.vectorcraft.png" alt="" width="32" height="32"> | **VectorCraft** | Vector illustration | [GitHub](https://github.com/storytold/vectorcraft) | [Website](https://getartcraft.com/apps/vectorcraft) |
| <img src="https://raw.githubusercontent.com/storytold/filmcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.filmcraft.png" alt="" width="32" height="32"> | **FilmCraft** | Video editing, color and sound | [GitHub](https://github.com/storytold/filmcraft) | [Website](https://getartcraft.com/apps/filmcraft) |
| <img src="https://raw.githubusercontent.com/storytold/lightcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.lightcraft.png" alt="" width="32" height="32"> | **LightCraft** | Photo library and raw development | [GitHub](https://github.com/storytold/lightcraft) | [Website](https://getartcraft.com/apps/lightcraft) |
| <img src="https://raw.githubusercontent.com/storytold/pdfcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.pdfcraft.png" alt="" width="32" height="32"> | **PdfCraft** | Reading, organizing and protecting PDFs | [GitHub](https://github.com/storytold/pdfcraft) | [Website](https://getartcraft.com/apps/pdfcraft) |
| <img src="https://raw.githubusercontent.com/storytold/effectcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.effectcraft.png" alt="" width="32" height="32"> | **EffectCraft** | Motion graphics and visual effects | [GitHub](https://github.com/storytold/effectcraft) | [Website](https://getartcraft.com/apps/effectcraft) |
| <img src="https://raw.githubusercontent.com/storytold/designcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.designcraft.png" alt="" width="32" height="32"> | **DesignCraft** | Page layout and publishing | [GitHub](https://github.com/storytold/designcraft) | [Website](https://getartcraft.com/apps/designcraft) |
| <img src="https://raw.githubusercontent.com/storytold/gridcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.gridcraft.png" alt="" width="32" height="32"> | **GridCraft** | Spreadsheets and data | [GitHub](https://github.com/storytold/gridcraft) | [Website](https://getartcraft.com/apps/gridcraft) |
| <img src="https://raw.githubusercontent.com/storytold/deckcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.deckcraft.png" alt="" width="32" height="32"> | **DeckCraft** | Presentations and slide shows | [GitHub](https://github.com/storytold/deckcraft) | [Website](https://getartcraft.com/apps/deckcraft) |
| <img src="https://raw.githubusercontent.com/storytold/cadcraft/main/assets/app-icon/cadcraft-64.png" alt="" width="32" height="32"> | **CADCraft** | Computer-aided design and drafting | [GitHub](https://github.com/storytold/cadcraft) | [Website](https://getartcraft.com/apps/cadcraft) |
| <img src="https://raw.githubusercontent.com/storytold/soundcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.soundcraft.png" alt="" width="32" height="32"> | **SoundCraft** | Recording, editing and mixing audio | [GitHub](https://github.com/storytold/soundcraft) | [Website](https://getartcraft.com/apps/soundcraft) |
| <img src="https://raw.githubusercontent.com/storytold/wordcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.wordcraft.png" alt="" width="32" height="32"> | **WordCraft** | Writing and document design | [GitHub](https://github.com/storytold/wordcraft) | [Website](https://getartcraft.com/apps/wordcraft) |
| <img src="https://raw.githubusercontent.com/storytold/figcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.figcraft.png" alt="" width="32" height="32"> | **FigCraft** | Interface design, components and prototypes | [GitHub](https://github.com/storytold/figcraft) | [Website](https://getartcraft.com/apps/figcraft) |
| <img src="https://raw.githubusercontent.com/storytold/anicraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.anicraft.png" alt="" width="32" height="32"> | **AniCraft** | 2D vector animation | [GitHub: AniCraft](https://github.com/storytold/anicraft) | [Website](https://getartcraft.com/apps/anicraft) |
|  | **ArtCraft** | AI-assisted image and video creation | [GitHub: ArtCraft](https://github.com/storytold/artcraft) | [Website](https://getartcraft.com/) |
| <img src="https://raw.githubusercontent.com/storytold/craft-launcher/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.artcraft-launcher.png" alt="" width="32" height="32"> | **ArtCraft Launcher** | Discover and install Craft apps | [GitHub: ArtCraft Launcher](https://github.com/storytold/craft-launcher) | [Releases](https://github.com/storytold/craft-launcher/releases) |
| <img src="https://raw.githubusercontent.com/storytold/craft-anything/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.craft-anything.png" alt="" width="32" height="32"> | **Craft Anything** | Inspect and build software | [GitHub: Craft Anything](https://github.com/storytold/craft-anything) | [Website](https://getartcraft.com/apps/craft-anything) |
| <img src="https://raw.githubusercontent.com/storytold/fontcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.fontcraft.png" alt="" width="32" height="32"> | **FontCraft** | Browse, compare and manage fonts | [GitHub: FontCraft](https://github.com/storytold/fontcraft) |  |
| <img src="https://raw.githubusercontent.com/storytold/materialcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.materialcraft.png" alt="" width="32" height="32"> | **MaterialCraft** | Procedural materials | [GitHub: MaterialCraft](https://github.com/storytold/materialcraft) | [Website](https://getartcraft.com/apps/materialcraft) |
| <img src="https://raw.githubusercontent.com/storytold/stencilcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.stencilcraft.png" alt="" width="32" height="32"> | **StencilCraft** | Stencil design and cutting preparation | [GitHub: StencilCraft](https://github.com/storytold/stencilcraft) |  |
| <img src="https://raw.githubusercontent.com/storytold/texturecraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.texturecraft.png" alt="" width="32" height="32"> | **TextureCraft** | 3D texture painting | [GitHub: TextureCraft](https://github.com/storytold/texturecraft) | [Website](https://getartcraft.com/apps/texturecraft) |

And [**ArtCraft**](https://getartcraft.com/) itself, our AI image and video studio for artists who want real control.

<br>

<p align="center">
  <a href="https://discord.gg/artcraft"><img alt="Join the ArtCraft community on Discord" src="https://img.shields.io/badge/Join%20us%20on%20Discord-5865F2?style=for-the-badge&logo=discord&logoColor=white" height="40"></a>
</p>

<h3 align="center">Come make things with us</h3>

<p align="center">
  Our Discord is where artists of every kind hang out: people who paint, shoot, draw, cut film,
  set type, make beats, and people still figuring out what they like to make. Share what you're
  working on, ask for help, tell us what's broken, or tell us what you wish these tools could do.
  Whatever your medium and however long you've been at it, you're welcome here.
</p>

<p align="center">
  <a href="https://discord.gg/artcraft"><b>discord.gg/artcraft</b></a> ·
  <a href="https://getartcraft.com/">getartcraft.com</a> ·
  <a href="https://getartcraft.com/apps">The Crafting Apps</a> ·
  <a href="https://getartcraft.com/apps/loopcraft">LoopCraft</a>
</p>

## Star history

[![Star History Chart](https://api.star-history.com/svg?repos=storytold/loopcraft&type=Date&legend=top-left)](https://www.star-history.com/?repos=storytold%2Floopcraft&type=date&legend=top-left)

## License and credits

LoopCraft is dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
Copyright (c) 2026 ArtCraft Team and the LoopCraft contributors. Required notices are in [NOTICE](NOTICE).

Bundled fonts, icons, images and other assets keep their own open licenses; each one is listed
with its author, source and license in [ATTRIBUTION.md](ATTRIBUTION.md).

LoopCraft ships no samples: its drum sounds are synthesised, and the demo songs are original
compositions written for it. Audio decoding uses the [Symphonia](https://github.com/pdeljanov/Symphonia)
decoders (MPL-2.0); the interface is built with [egui](https://github.com/emilk/egui) and set in [Roboto Condensed](https://fonts.google.com/specimen/Roboto+Condensed) (SIL OFL 1.1),
with the [craft-fonts](https://github.com/storytold/craft-fonts) faces (SIL OFL 1.1) for other scripts in builds made with them.
Atomic saves, quitting the platform's way and the window frame come from the shared Crafting Apps libraries, [craft-libs](https://github.com/storytold/craft-libs).

The app icon (an engraved woodpecker on a violet tile) is original work of the LoopCraft contributors,
under the same license; its files are in [`assets/app-icon/`](assets/app-icon/).

The ArtCraft name, wordmark and logos in [`docs/brand/`](docs/brand/) are trademarks of the
ArtCraft Team and are not covered by this license. They may be used only unmodified, and only as
part of this repository and LoopCraft, under [`docs/brand/LICENSE-brand.txt`](docs/brand/LICENSE-brand.txt).
Forks and modified versions must remove them.

<p align="center">
  <a href="https://getartcraft.com/"><img alt="ArtCraft" src="docs/brand/artcraft-mark.png" width="28"></a><br>
  <sub>Made by the <a href="https://getartcraft.com/">ArtCraft</a> team and community.</sub>
</p>
