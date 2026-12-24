# LoopCraft — instructions for agents

LoopCraft is a clean-room, open-source, pure-Rust pattern-based music workstation targeting workflow parity with the incumbent pattern-based workstation (and beyond). Native on macOS, Windows, Linux and FreeBSD; web via WASM. Sibling of `../photocraft`, `../vectorcraft`, `../filmcraft`, `../lightcraft`, `../pdfcraft`, `../effectcraft` and `../designcraft`, with the same conventions.

## Start every session here
`plan/` is maintainer-local (gitignored). Public equivalents: [`ROADMAP.md`](ROADMAP.md), [`docs/`](docs/).
1. Read `plan/STATUS.md` and `plan/execution-plan.md` if they exist, then [`ROADMAP.md`](ROADMAP.md) and [`docs/parity.md`](docs/parity.md): the catalog entries that aren't live are the work list.
2. Read `../craftrules/AGENTS.md` and the standards it points to.
3. Don't stop to ask; pick the next arc, land it green, commit, push.

## Non-negotiables
**Read [`AGENTS.md`](AGENTS.md) first; its rules override everything here.** No assets from proprietary products; every asset licensed + attributed (`cargo xtask assets`).
- **Never crash** (AGENTS.md "Never crash"). No `unwrap()`/`expect()`/`panic!`/`unreachable!`/`todo!`/`unimplemented!`/`unsafe` outside tests (`crates/plugins`, the host for installed CLAP and VST3 plugins, is the one place `unsafe` is allowed). Audio is never NaN and never above full scale.
- **Clean-room.** Behaviour and public docs only. No GPL/LGPL/AGPL code. No Tauri, no webview, no JavaScript.
- **Layering** (`cargo xtask layers`): `dsp` < `project` < `audio`, `audiofile` < `engine` < `automation`, `plugins` < `ui-egui`. Nothing below `ui-egui` depends on egui/eframe/winit/cpal; everything but `automation` and `plugins` builds for wasm32.
- **Time is ticks:** `loopcraft_project::PPQ` (96) per quarter note; a step is `STEP` (24). Keys are MIDI numbers; C5 = 60.
- **The project is serde data** (`crates/project`). Instruments and effects are `Plugin { kind, params }` described by static tables in `plugins.rs`: add a parameter there and the editor window, commands, CLI and MCP pick it up.
- **Everything is a command** (`crates/engine/src/commands.rs`): id, label, menu path, shortcut, params, run. UI, CLI, control channel and MCP dispatch by id through `Session::execute`, which makes the undo step. Register new commands under the id the parity catalog (`catalog.rs`) already names.
- **Everything is agent-drivable:** every interactive control is a framework component that carries its automation key (`Props::automation_key`: `rack.0.step4`, `mixer.3.volume`) into the access tree, which the control channel reads; UI state that matters is in `Session` (serde) and shows up in `inspect`.
- **Programmatic calls never open dialogs.** Only `LoopcraftApp::invoke` (menus, shortcuts) asks the host for a file path.
- **Design tokens:** colours and metrics are the framework's semantic theme tokens, never hard-coded in a panel; LoopCraft's palettes are the theme documents `crates/ui-egui/themes/loopcraft-*.json`, and its icons the line glyphs of `crates/ui-egui/src/glyphs.rs`. There is one style (flat faces with tight corners, line icons, one accent for what is on) in three palettes: Charcoal, the default (cool slate greys, a violet accent: the app icon's colour), Dark and Light. Every pixel is drawn by us. Components read the tokens of the theme in force, so every theme works. The UI font is the bundled Roboto Condensed variable font in two weights: the regular one for labels, the display one for menus, headers and displays. Workspace windows (the framework dock, `crates/ui-egui/src/dock.rs`) float over the workspace or are maximised in it by default (the playlist maximised, the channel rack floating; a window key raises a covered window and hides the one in front); View ▸ Layout ▸ Tiled docks them instead (playlist/piano roll tabs on the left, rack over mixer in a column on the right). Match the incumbent's workflow, never its skin.
- **Community links** (Help menu): https://discord.gg/artcraft, https://getartcraft.com, https://getartcraft.com/apps/loopcraft, https://github.com/storytold/loopcraft (`loopcraft_engine::LINKS`).
- **Quality gates** before every commit: `cargo xtask ci` (fmt, clippy -D warnings, tests, layers, assets, wasm, parity).
- **Commits:** one arc per commit, only green states; push to `main`. `release` is protected and builds signed installers.

## Running and looking at the app
- `cargo run -p loopcraft -- --demo --control 9878` opens the desktop app with the JSON-lines control server (`crates/ui-egui/src/control.rs` documents the methods) and prints the control token it generated; `--control-token-file <file>` fixes one, which `loopcraft-cli control 9878 <method> --control-token-file <file>` signs in with.
- For UI work, **look at the result**. Headless (no window, works while the user is busy): `cargo run -p loopcraft-ui-egui --example snapshot -- --out ui.png --step '{"method":"ui.click","params":{"id":"rack.0.step4"}}'` (steps are control-channel requests; `--script steps.jsonl`; `{"method":"snap","params":{"path":…}}` for intermediate shots). Or drive the live app: `loopcraft-cli control 9878 ui.screenshot '{"path":"shot.png"}' --control-token-file <file>`.
- Listen to the result too: `loopcraft-cli render --demo -o demo.wav`, and assert on audio in tests (energy at the beats, peak, length) rather than trusting it.
- Incumbent reference: observe the incumbent on the maintainer's machine; keep captures in `plan/reference/` (gitignored), never commit them.
- The desktop exe is locked while it runs on Windows: close the app before `cargo build`.
