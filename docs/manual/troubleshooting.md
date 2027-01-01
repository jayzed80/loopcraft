# Troubleshooting

What you can do here: get sound out, find where LoopCraft keeps its files, and get work back after
a crash. The folder names and behaviour below are taken from the code; the device advice was not
tested on hardware.

## No sound

Work down the list.

1. **Is it playing what you think?** The transport reads **PAT** or **SONG**. In song mode an empty
   playlist plays nothing; press <kbd>L</kbd>.
2. **Is anything muted or soloed?** Check the lights in the channel rack, on the playlist's tracks
   and in the mixer. A solo anywhere silences the rest.
3. **Is the master up?** The knob after the menus in the toolbar is the master volume.
4. **Does the channel reach the master?** Select its mixer track: the light at the foot of the
   master strip is its route to the master.
5. **Did a sample or instrument fail to load?** Look for a red outline around the channel name in
   the rack. Hover over the name to see which file is missing or why the instrument failed to load.
   For a missing Sampler file, click the channel name, click the waveform bar and choose the moved
   file or a replacement. The outline clears as soon as the sample loads.
6. **Is the output open?** **Options ▸ Audio settings** says which device is open, or "No audio" and
   why. While the output is not playing (the sound server was not up when LoopCraft started, or
   the device was unplugged), LoopCraft tries to open it again every 2 seconds, on the system
   default device if the chosen one is gone, and the status line says "Audio output back" when it
   is. If it comes back at another sample rate, installed plugins are loaded again, which may wait
   until the window is shown. To use a device you have just plugged in, pick it as the output device; press
   **Rescan devices** if it is not listed. **Test tone** plays a short note on the selected
   channel.
7. **Crackle?** Raise the buffer size on the same tab. Smaller is more immediate, larger is safer.
8. The scope and the voice count in the toolbar's top row show whether the engine is producing
   sound at all. If they move and you hear nothing, the problem is after LoopCraft: the device or
   the system's volume.

## Recorded audio is late, early or missing

- **Late or early by a constant amount:** the devices misreport their latency. Under **Options ▸
  Audio settings**, join output and input (a cable, or the microphone at the speaker), press
  **Measure round trip** with the song stopped and take the offset it offers. Or set **Recording
  offset** by hand: positive moves takes earlier.
- **"Nothing heard":** the measurement did not hear its sweep. Turn the input and the output up,
  check that the input channel chosen is the one the cable goes into, and keep the room quiet.
- **Recording did not start:** the hint bar says why; usually there is no input device. Choose one
  under **Options ▸ Audio settings** and press **Rescan devices** after plugging it in.
- **Monitoring switches itself off:** the input runs at another sample rate than the output. Set
  both to one rate in the system's sound settings, or choose the output's rate under **Sample rate**.
- **Feedback when monitoring:** use headphones, or switch **Monitor input** off.
- **The clip light is lit:** the input reached full scale. Turn it down at the interface and record
  the take again; click the light to put it out.

## MIDI keyboard does nothing

- After plugging in the keyboard, wait a few seconds and choose **Enable** on its notification.
  If the port is in use, close the application using it and choose **Retry**.
  If the notification is missing, switch its port on under **Options ▸ MIDI settings**. Use
  **Rescan devices** if the port is missing from the list. A port that is switched on but unplugged
  is shown as "not connected".
- **Incoming MIDI** below the ports lists the last 64 supported messages from enabled inputs in
  arrival order. Each row shows the source port, the channel when applicable, and the message.
  Note-on shows the key and velocity. Note-off shows the key. The log also shows controller numbers
  and values, pitch bend, pressure and transport messages. Scroll up to inspect earlier rows,
  or Tab to the log and use the arrow keys, Page Up, Page Down, Home and End.
  Play a key or move a knob to check the connection. Clock ticks and unsupported messages such as
  program changes do not appear. Inspecting the log works with Record disarmed. With MIDI settings open,
  query `ui.widgets` with the prefix `settings.midi.monitor` to read the rows in its `value`.
- It plays the channel selected in the rack.
- Its knobs do nothing until you [link them](automation.md#midi-controller-links), and
  **Options ▸ Enable MIDI remote control** must be on.

## After a crash

While a project has unsaved changes, LoopCraft keeps a recovery copy and refreshes it every fifteen
seconds (set under **Options ▸ General settings**). If the app closed without asking about them, the next
start asks **Recover your work?** with **Recover** and **Discard**. Recovered work opens as an unsaved
project: save it. Escape decides nothing: the copy stays, and the next start asks again.

Each save also keeps the version it replaced as a backup. **Options ▸ File settings** lists them,
newest first; click one to open it.

## A plugin with a big library loses sounds or crashes

On Linux, FreeBSD and macOS a process may have only so many files open at once, and plugins share
LoopCraft's allowance (a bridged plugin's helper processes inherit it). LoopCraft raises its own
allowance to the most the system grants it as it starts. If a big sample library still runs out:

- Start LoopCraft from a terminal. A line `loopcraft: open-files limit not raised as asked` means the
  raise failed, or could not be confirmed.
- `ulimit -Hn` in that terminal shows the hard limit LoopCraft started with; it cannot go past it.
  Raise it in the system's settings and start LoopCraft again:
  - Linux: `/etc/security/limits.conf` or the systemd `DefaultLimitNOFILE`.
  - FreeBSD: the hard limit a login inherits comes from its login class, and the kernel caps every
    process at `kern.maxfilesperproc`. Steps 1 and 2 need root:
    1. If `sysctl kern.maxfilesperproc` is lower than the limit you want, raise the kernel cap
       first (`sysctl kern.maxfilesperproc=…`, and in `/etc/sysctl.conf` to keep it). A login
       that starts while the cap is lower is held to the cap for its whole session.
    2. Raise `openfiles-max` for the account's login class (`default` unless it was given
       another) in `/etc/login.conf`, and rebuild the login capability database with
       `cap_mkdb /etc/login.conf`.
    3. Log out and in again, check `ulimit -Hn` in the new session, then start LoopCraft from it.

    Raising the kernel cap alone leaves a low login-class limit as it was.
  - macOS: `kern.maxfilesperproc`.

## Names show as boxes

Names in Japanese, Chinese, Korean, Arabic and other scripts need the shared Crafting Apps fonts
([craft-fonts](https://github.com/storytold/craft-fonts)). Desktop releases include them; a build from
source has them only when built with `CRAFT_FONTS_DIR` set to the absolute path of a craft-fonts
checkout (see the README's **Build and run**). Without them those letters are drawn as boxes. The
project still holds the names as typed: nothing is lost, and a build with the fonts shows them.

## Where files live

The **user data folder**:

| System | Folder |
|---|---|
| Windows | `%LOCALAPPDATA%\LoopCraft` |
| macOS | `~/Library/Application Support/LoopCraft` |
| Linux, FreeBSD | `$XDG_DATA_HOME/loopcraft`, else `~/.local/share/loopcraft` |

**Options ▸ File settings** shows it and opens it in the file manager. **Help ▸ Diagnostics**
reports it too.

| In it | What it is |
|---|---|
| `prefs.json` | Settings, shortcuts, theme |
| `library.json` | The browser's folders and favourites |
| `autosave-….loopproj` | A recovery copy, with a random name, present while there is unsaved work or work left to recover (`autosave.loopproj` or `autosave-2.loopproj`, for example, when an earlier LoopCraft wrote it; once offered, its work moves to a random name and an empty file stays) |
| `backups` | Earlier saves of each project (the folder can be changed in File settings) |
| `templates` | Your templates |
| `presets` | [Your presets](instruments.md#your-own-presets), a folder per plugin |
| `recordings` | Takes, rendered patterns and audio edits of projects that were never saved |
| `… edit 1.wav` and so on | Audio edits that were not applied yet when LoopCraft closed without asking |

Beside each saved project file: a `recordings` folder with that project's takes, rendered patterns
and audio edits.

## Something else

- **Options ▸ Debugging log** lists the commands that ran and the errors they gave.
- **Help ▸ Diagnostics** gives the version, system and audio state to quote in a report.
- Tell us on [Discord](https://discord.gg/artcraft) or open an issue on
  [GitHub](https://github.com/storytold/loopcraft).

## Known limits

- Only Windows has been run by hand so far, according to the project's roadmap.
- Recording and MIDI are untested on hardware: latency compensation, monitoring and the round-trip
  measurement were checked against scripted devices only.
- The FreeBSD build has no MIDI ports: the MIDI library it would use has no FreeBSD backend.
- A project stores sample paths as they were when loaded; moving a project without its samples
  breaks them. A [zipped package](files.md#packages) carries them along.
