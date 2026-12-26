# Browser

What you can do here: see what the project holds, find instruments and effects, browse your own
folders of sounds, hear a file before you use it, and drag things into the rack, the playlist, the
piano roll and the mixer.

Show or hide it with <kbd>Alt</kbd>+<kbd>F8</kbd>.

## Tabs

| Tab | What it lists |
|---|---|
| ALL | Everything below, in one tree |
| PROJECT | The project's patterns, its automation clips, its undo history and its channels |
| PLUGINS | The built-in instruments (Generators) and effects, and their presets: the factory ones, then [your own](instruments.md#your-own-presets) |
| FILES | Your favourite files and the folders you added |
| FAVOURITES | Everything you starred: files, instruments, effects, presets and automation clips |

Click a folder to open or close it.

- A **pattern**: click to select it.
- An **automation clip**: click to open it in the automation editor. The **Automation clips**
  folder shows once the project has one.
- A **history** entry: click to go back (or forward) to that step.
- A **channel**: click to select it.
- A **preset** (PLUGINS tab, shown as "Plugin: name"): a click or a double click only selects it.
  Drag it (see below), press <kbd>Enter</kbd> on it, or right-click ▸ **Load into selected
  channel** for an instrument's preset or **Load into selected mixer track** for an effect's. An
  instrument's preset loads into the selected channel; an effect's into the first effect of that
  plugin on the selected mixer track. When the selected channel holds another instrument, or the
  track has no such effect, nothing changes and the status bar says why: a preset only ever loads
  into its own plugin, even where another plugin has one of the same name.

## Your folders

On the FILES tab, **Add a folder…** adds a folder of sounds; **Options ▸ File settings** lists the
folders and removes them. The browser shows audio files, SoundFonts and MIDI files in them.

![The Files tab with one folder open and the right-click menu of a sound](images/browser-files.png)

- Click a sound to hear it. Click a MIDI file to hear its notes, at the file's timing, played by a
  plain preview tone: nothing is added to the project until you open it (right-click ▸ **Import**,
  or a double-click), which offers the [import choices](files.md#import). Clicking another file
  stops the one playing. The hint bar flags a partial MIDI preview when the five-minute window,
  20,000-note limit or one-second limit on held notes affects playback. Hover over the hint bar
  to read the full warning.
- Right-click it for **Preview**, **Load into selected channel**, **Add as new channel**,
  **Add to favourites** and **Show in file manager**. A file found by a search, a tag or in the
  favourites also has **Open containing folder**: the search and the tags are cleared, its folder
  opens in the tree with the file selected and in view, and the sounds beside it are a click away.
  If a tagged or favourite file is more than eight folders below your nearest added folder, add its
  containing folder with **Add a folder…** on the FILES tab and try again.
- Right-click a folder to **Rescan** it, or to **Process…** its audio files: trim, mix to mono,
  convert or normalise every one into another folder ([audio editor](audio-editor.md#processing-a-folder)).

Favourites are listed in their own folder at the top of the tab, and in the FAVOURITES tab with
the instruments, effects, presets and automation clips you starred (from a row's right-click menu, or the star at
its right end under the pointer). An automation clip's star is saved with the project and stays
on that clip: it does not pass to another clip, or to another project's.

## Tags, Back and Collapse all

Right-click a file, a pattern, an automation clip, a channel, an instrument, an effect or a preset ▸ **Tags** to tick
your tags on it, or **New tag…** to make one. The **TAGS** key at the left of the footer lists
them: tick one or more and the tree shows only what carries any of them, with the tagged files
wherever they are. **Clear** shows everything again.

The title bar's keys: the **options** arrow (which tab shows, and the rest of this list), the up
arrow (**Collapse all**: every open folder closes) and **Back** (to the row selected before this
one). The options menu's **Reread all folders** reads every open folder again, so files and
folders made or removed since show as they are now (a folder that has gone closes), and a search
looks through your folders again. With a file selected, a panel over the footer shows its title, date (in UTC), size and path;
the folder key in the footer shows it in your file manager.

## Search

Click the search field (or the search key beside it) or press <kbd>Ctrl</kbd>+<kbd>F</kbd> and type. The tree narrows to what
matches in the project, the plugins and your folders. <kbd>Esc</kbd> or the cross clears the search.

![The browser narrowed to the two files whose names contain "loop"](images/browser-search.png)

## Drag and drop

| Drag | Onto | Result |
|---|---|---|
| A sound | A Sampler's row in the rack | Replaces that channel's sample |
| A sound | Another row, or **+** under the rows | A new Sampler channel |
| A sound | The playlist grid | A new Sampler channel and an audio clip where you let go |
| A pattern (PROJECT tab) | The playlist grid | A clip of that pattern |
| An automation clip (PROJECT tab) | The playlist grid | A clip of that automation clip, as long as its curve (at least a bar) |
| A sound, a pattern or an automation clip | A playlist track's header (its name or anywhere else on it) | The same, on that track at the playhead (in pattern mode, at the start of the song) |
| An instrument | The rack | A new channel |
| An instrument's preset | A row in the rack playing that instrument, or between rows | Loads the preset into that channel, or adds a channel with the preset loaded |
| An effect's preset | A mixer strip or a linked playlist track's header | Adds the effect to the track with the preset loaded |
| An effect | A mixer strip | The effect in that track's next free slot |
| An effect | A linked playlist track's header | The effect in the linked mixer insert's next free slot |
| An effect | An unlinked track header or the playlist grid | The project stays unchanged |
| A MIDI file | The rack or the playlist grid | A channel for each of its tracks, with their patterns and clips (the project keeps its tempo) |
| A MIDI file | The piano roll's grid | Its notes for the channel shown, in the pattern shown, from the snap line at or before the pointer; a file of more than one import part asks which |
| A pattern (PROJECT tab) | The piano roll's grid | Its notes for the channel shown, pasted into the pattern shown with its start on the snap line at or before the pointer (a pattern with none for that channel cannot be dropped) |

## Known limits

- Favourites (but an automation clip's star), tags, folders and the plugin list are kept per user, not per project.
- A tag is kept by a pattern's, automation clip's or channel's place in the list: it stays with the place, not with
  what is there in another project.
- Loading a SoundFont from the browser was not tried for this manual.
