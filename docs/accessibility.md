# Accessibility

Where LoopCraft stands for people who work with the keyboard alone, with a screen reader, or who
need stronger contrast, larger lettering or less motion. The how-to is in the manual:
[Keyboard and screen readers](manual/interface.md#keyboard-and-screen-readers).

**The standard.** craftrules has no accessibility standard yet, so this page measures against the
parts of [WCAG 2.1](https://www.w3.org/TR/WCAG21/) level AA that apply to a desktop application.
When craftrules gains one, this page is where LoopCraft answers it.

**Not verified with a real screen reader.** Everything below about screen readers is what
LoopCraft puts into the accessibility tree, checked by tests that read that tree the way a screen
reader does. Nobody has yet listened to it. On Windows, try Narrator first (it is built in and
reads UI Automation directly, which is what the tree is published as), then NVDA.

## How it is built

- Every control is a framework component, and the framework's access node carries its role, name
  and value to [AccessKit](https://accesskit.dev) through egui: a role, a name taken from the
  leading words of its hint, the whole hint as its description, and its shortcut when the hint names
  one. A component that knows more says more (a knob is a slider with a value, a light a switch, a
  lit key a pressed button, a drop-down a combo box with its choice, a menu entry a menu item), and
  the panel that places it adds what only it knows: whose control it is ("Kick, channel 1, step 5"),
  a value in its own units ("-6.0 dB", "30% left"). The same node carries the control's automation
  key, so agents and assistive technology read one tree.
- The desktop app is built with eframe's `accesskit` feature: UI Automation on Windows,
  NSAccessibility on macOS, AT-SPI on Linux and FreeBSD.
- **It costs nothing until someone listens.** egui builds the tree only while assistive technology
  is connected, and every description is written inside a closure that does not run otherwise.
- The keyboard model is the framework's focus policy (Tab order, arrow groups, the menu bar's
  keys); `crates/ui-egui/src/tests_keyboard.rs` holds LoopCraft's keyboard tests. Beyond Tab and
  the arrows it has the menu bar (F10, Alt and a letter except on macOS, the arrows and
  letters in a menu), grids (a rack row's steps and controls, the drum pads, the playlist's pattern
  list and all its track headers are one Tab stop each, walked by the arrows; the mixer's strips
  are walked the same way) and the cursors of the piano roll and the playlist. The Enter or Space
  that presses a control is spent on it: the list or window it opens takes the keyboard but not
  that key (tested).
- `ui.widgets` is the projection of that access tree: what agents drive is what assistive
  technology reads, and `ui.widgets` gives each control's value as a screen reader is told it (the
  transport's position, a fader, a meter's peak, a read-out).

Frame cost, from `cargo test --release -p loopcraft-ui-egui perf::bench -- --ignored --nocapture`
(mean milliseconds to lay a frame out; one run on the development machine, where runs differ by a tenth or so):

| Scene | No screen reader | Screen reader listening |
|---|---|---|
| Demo song | 0.36 | 0.47 |
| Large project (60 channels, 3000 clips) | 0.86 | 1.03 |
| Every tool window open | 0.99 | 1.97 |

An idle app asks for no frame either way (`perf::an_idle_app_stops_painting_and_its_frames_keep_nothing`).

## Against WCAG 2.1 AA

| Criterion | State | Notes |
|---|---|---|
| 1.1.1 Non-text content | Mostly | Icon buttons, lights, knobs and faders have names. The scope, the meters, waveforms and envelope drawings have none |
| 1.3.1 Info and relationships | Partly | Roles, states and values are told, and a step its place in its row ("5 of 16"). Channel rack rows, mixer strips, and named window pages (such as a sampler's Sample, Amp or Filter tab, and Settings pages) are AccessKit groups named by their channel, track, or page |
| 1.3.2 Meaningful sequence | Yes | Focus and reading order are the order the controls are laid out in: menus, toolbar, browser, then each window |
| 1.4.1 Use of colour | Partly | A lit step, light or key is also told as pressed or on. On screen, a step that is on differs from one that is off by brightness alone |
| 1.4.3 Contrast, text (4.5:1) | With **High contrast** | Follows the system setting by default and can be overridden in Settings. Tested for lettering and dim lettering on every panel token in all three themes (the framework theme crate's contrast cases: `non_text_contrast_min_matches_theme_values`, `strong_accent_hover_and_pressed_are_visible_and_keep_text_contrast`, and its contrast report). Without it, dim lettering in Charcoal is as low as 3.7:1 on the lighter keys |
| 1.4.4 Resize text | Yes | **Interface scale** follows the system text scale by default and can be overridden up to 200% in Settings (250% from `options.set`). At 200% in a 1920×1080 window the toolbar leaves out the groups that do not fit, and a tool window or dialog too large for the workspace (the riff machine, the audio and automation editors, the welcome window) scrolls (tested: `tests_journeys::tool_windows_and_dialogs_fit_a_1920x1080_window_at_twice_the_interface_scale`) |
| 1.4.11 Non-text contrast (3:1) | With **High contrast** | Follows the system setting by default and can be overridden in Settings. Control outlines, the accent and the lights, tested as above. The focus ring is at least 3:1 on every panel with or without it |
| 1.4.13 Content on hover | Yes | Hints show in the hint bar, not in pop-ups over the content |
| 2.1.1 Keyboard | Mostly | Every registered control can be focused and pressed; sliders turn from the arrows; the menu bar opens with F10, or with Alt and a letter except on macOS; drum pads are struck by Enter or Space; the lines on a sampler's or a pad's waveform move by the arrows. Notes and clips are written, selected, moved, lengthened and removed with a cursor on the grid, and both note and clip starts are trimmed there too; both grids' editing keys are commands, rebound like any shortcut. Not from the keyboard: fades and gain handles, automation points in the playlist, the velocity lane, the ruler's time selection, and drag-only handles (the dock divider) |
| 2.1.2 No keyboard trap | Yes | Tab leaves every panel; Ctrl+F6 goes round them (to the tab in front, where two share a place); Escape lets go; closing a window or a menu gives the keyboard back to what opened it (tested) |
| 2.1.4 Character key shortcuts | Yes | Every shortcut can be rebound or removed, and the typing keyboard can be switched off. Letters jump to a menu's entries only while the keyboard is in that menu |
| 2.3.3 Animation from interactions (AAA) | With **Reduce motion** | Follows the system setting by default and can be overridden in Settings. No fades, easing or smooth scrolling. The playhead and the meters still move: they are the information |
| 2.4.3 Focus order | Yes | Registration order, panel by panel |
| 2.4.7 Focus visible | Yes | A two-pixel ring in the theme's `FOCUS` colour over a dark seam, around painted controls and egui's own (menu entries) alike, and around the cursor of the piano roll and the playlist; a text field is outlined in the same colour. The ring is the keyboard's: pressing a control with the mouse draws none (tested) |
| 2.5.5 Target size (AAA; 2.2 asks 24 px) | Partly | See below |
| 3.2.1 On focus | Yes | Focusing a control does nothing but scroll it into sight |
| 4.1.2 Name, role, value | Mostly | See the first row; unverified with a real screen reader |

## Panels

| Panel | Keyboard | Screen reader |
|---|---|---|
| Menus, toolbar, hint bar | Full: F10 for the bar, or Alt and a letter except on macOS; arrows, Home, End and letters in a menu; Right and Left for submenus and the next menu; Escape a level at a time | Full |
| Browser | Full (from its search field, or with the pointer over it and nothing focused, the arrows also walk a cursor of its own) | Rows are tree items with their name and whether they are current; no levels |
| Channel rack | Full. A row is two Tab stops (its controls, its steps); the arrows walk along a row and from row to row, Ctrl+Left and Ctrl+Right a beat of steps, Home and End to the row's ends. The mixer-track box is not set from the keyboard | Full; a step tells its place in the row |
| Mixer | Full: Left and Right go to the same control of the next strip (the mixer scrolls along), Up and Down along a strip, Tab through every control; the effect slots by Tab | Full; meters are not told |
| Plugin windows, channel settings | Knobs, selectors, presets, pages. The drum pads are one Tab stop: arrows from pad to pad, Enter or Space strikes | Full; envelope and spectrum drawings are not told |
| Settings, export, pickers, tools, prompts and questions | Full | Full |
| Piano roll | Tools, strip and menus. On the grid a cursor: arrows move it (Ctrl a bar, an octave), Shift+arrows select; Insert writes a note, Enter selects the note under it (or writes one), Alt+arrows move the selection a step or a semitone (Ctrl as well: a bar, an octave), = and − change its end, Alt with = and − its start, Delete removes. The editing keys are commands (`pianoRoll.*`): an undo step each, and rebindable | Summary on the grid and, as its value, where the cursor is, the note under it, how many are selected and what the last editing key did ("Note added. C5, bar 2 beat 3, on a note 2 steps long"); notes in sight as list items (pitch, place, length, selected), read-only |
| Playlist | Tools; the pattern list (one Tab stop, Up and Down from pattern to pattern; Space selects the pattern for placing, Enter opens it for editing, Right goes to its Open for editing key); the track headers (all one Tab stop before the grid: Up and Down from track to track, Left and Right along a header, Enter on a name renames); clip menu buttons. Tab to a time marker and press Enter to jump or Ctrl+Enter (Cmd+Enter on macOS) to select its section. The ruler is no Tab stop (all it does, it does where the pointer is). On the grid a cursor as above, on a track: Enter or Insert places the selected pattern or selects the clip there, Alt+arrows move clips a step or a track, + and − trim their end, Alt with + and − their start, Delete removes. These are commands (`playlist.cursor…`) whose keys can be changed, and work on the grid only | Each pattern in the list as a list item named by the pattern, selected while it is the one selected for placing (pressing it selects it) or, while patterns are picked with Ctrl or Shift for transposing, while it is one of the picks; the one selected for placing also says "Placed by a click on the grid", picked or not; and beside it a button to open the pattern for editing; summary on the grid and where the cursor is ("track 2, bar 5 beat 1"); clips in sight as list items (name, track, place, length, selected), read-only |
| Audio editor, automation editor | Buttons and knobs; the drawings as above | Buttons and knobs only |

## Small targets

A control's hit area is at least 20×20 logical pixels where its neighbours leave it the room: the
lights (mute, effect switches, toggles) and the float and close marks answer in a 20×20 area around
a smaller drawing. These remain smaller, because what is beside them is in the way or because
their drawing is their hit area:

| Control | Size | Why |
|---|---|---|
| Rack steps | 13×20 | Sixteen to a bar, side by side |
| Rack channel selector | 14×20 (drawn 6 wide) | All the room between the name and the steps |
| Mixer peak read-out | 32×12 | Over the meter |
| Mixer fader | 17 wide | The strip's width |
| Playlist pattern rows and track names | 17 to 19 high | Row height |
| Scroll bars | 9 to 10 thick | |
| Panel divider | 5 wide | |
| Menu titles, search field | 15 to 18 high | egui's own widgets |

## What is missing

1. A session with a real screen reader on each platform, and fixes for what it finds. Whether a
   reader speaks the cursor of the piano roll and the playlist as it moves, and what a piano roll
   key did to a note (both are the grid's value, which changes under the focus), is the first
   thing to listen for. The playlist's grid does not yet say what a key did.
2. Actions on the notes and clips a screen reader lists (they are read-only), and the handles that
   only a drag moves: fades, gain, automation points, the velocity lane.
3. The Menu key (the windowing layer does not deliver it), and Alt alone to reach the menu bar
   (F10 does, and Alt with a menu's letter except on macOS; Alt+T is Add time marker until it is rebound).
4. The web build: it paints into a canvas and publishes no accessibility tree.
5. Localisation of names and hints.
