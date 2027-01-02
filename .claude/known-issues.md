# Known issues we chose not to fix

Read this before reporting a bug-hunt or review finding. Each entry was found, looked at and
left on purpose (maintainer decisions, 2026-12-31 unless dated). Report one again only with new
evidence: a user's report, a hardware capture, or a worse effect than the one given here. What
is right by design is under "Intentional, don't flag" in `AGENTS.md`, not here.

When the maintainer decides to leave a finding, add it here with its effect and the reason.
When one gets fixed, remove it.

## Device I/O

- **MVX2U Gen 1 with Config Lock on:** writes are reported as done, **Mute included**. Whether a
  real one ignores them is unconfirmed, and no Gen 1 is at hand. If it does, Mute shows ON over
  a live mic until the next live poll a second later, and `--mute on` reports a mute that didn't
  happen: a P0 as soon as anyone confirms it.
- **MVX2U Gen 1, slow ack:** `get_state_mvx2u()` reads Config Lock first, and
  `send_get_past_strays()` doesn't skip a stray for that GET. An ack later than 15 ms, right
  after a SET, could fail the readback or show the lock as off until the next read. Reading the
  gain first would avoid it, but changes the readback order: needs a Gen 1 capture first.
- **MV7:** a read's reply that comes after its timeout can be taken as the answer to the next
  write, **Mute included**: it could show ON over a live mic until the next live poll. No MV7 is
  known to answer that late.
- **Sequence numbers:** a packet whose write failed keeps its number, so the next one skips it.
  The fake refuses a skipped number after `fail_io` (not after `fail_after`), and then shows Mute
  ON over a live mic until the reconnect, about 4 s. Giving the number back could repeat one the
  device did get. Real devices answer reads after a jump: each run starts again at 0, and a TUI
  kept reading after command-line runs (MVX2U Gen 2, 2026-10-24). Whether a write straight after
  a jump is taken is unconfirmed (2027-01-02).
- **Factory Reset on a muted device that still answers a second later:** the live poll's mute read
  would replace "device is restarting" with "Settings not read yet — press r to retry". Seen only
  on a fake changed to keep answering; whether a real one does is unconfirmed. MVX2U Gen 2, MV6
  Gen 2 and MV7+ (2027-01-02).
- **MV7+ pulsing theme** changed by another shurectl still shows, and is saved, as the one chosen
  here, also after `r`: the mic doesn't report it, and forgetting it on `r` would drop a real
  choice.
- **Unknown values:** the binary models' `from_byte()` functions decode an unknown enum byte to a
  default, which then shows as read. No device is known to send one.
- **A binary model that stays plugged in but stops answering** nearly freezes the TUI, as each
  live poll waits out its timeouts. Whether a real mic ever does is unconfirmed.
- **A blank device name** can't be read, and an identity string of only NULs shows as blank,
  not "Unknown". No device is known to send either.
- **Device discovery:** the vendor-page filter in `shure_devices()` looks at all devices
  together, so a model without a vendor page would vanish beside one that has it (none is known
  to lack it). An empty USB serial isn't treated as missing. `--device <USB serial>` doesn't skip
  a counterfeit.
- **Two mics of one model with the same or an empty USB serial:** after unplugging the open one, a
  reconnect can open the other, as `same_devices()` compares only the model and USB serial. No
  Shure mic is known to lack a serial of its own (2027-01-01).
- **Windows, a mic another program holds exclusively:** hidapi then opens it without read or write
  access and calls that a success, so the first write fails and the mic shows as disconnected,
  without the "Cannot open device" hint. Read in hidapi 2.6's source, not run; whether MOTIV ever
  opens a mic that way is unconfirmed (2027-01-01).
- **Gain Lock switched on by another program** isn't noticed until `r`, as the live poll doesn't
  read it: a gain step shows the new value for up to a second, then the mic's own. The mic's gain
  doesn't move (2027-01-01).
- **Device picker:** a serial reply later than its timeout can cost that row its name. It never
  shows a wrong one. Read in the code, not run (2027-01-01).

## Meter and gain check

- On real PulseAudio (not PipeWire), a source in a 24-bit format reads about +6 dBFS even when
  quiet: cpal doesn't sign-extend its samples. Seen with a fake server only, and no Shure mic is
  known to get such a source.
- A meter thread stuck on a sound server that doesn't answer keeps stderr on `/dev/null` and its
  input open until shurectl exits. A start that stalls and then fails says so twice.
- After "Heard nothing", the advice can name the wrong input.
- "Gain check stopped: …" can lose its last words at 80 columns.
- A panic in the meter thread garbles the terminal, in debug builds only.

## Screen and keys

- Ctrl+Alt+letter acts as the plain letter: Windows sends AltGr that way.
- The status bar's key hint stays visible under popups.
- A held Enter can still confirm a prompt when the key repeats slower than about every 150 ms, or
  is let go right after its first repeat, and two Enters almost 300 ms apart can count as one
  press of its own while shurectl is busy. Waiting longer would slow every confirmation
  (2027-01-01).
- Saving, deleting or renaming a preset puts the next live poll off by up to a second
  (2027-01-01).
- **A key pressed right after a terminal resize, while the main screen waits on the device** (`r`,
  a preset load, a busy wait), does nothing until the next key, and then both act. crossterm
  0.29 forgets a key that waits together with a resize (`try_read()` in its `unix/mio.rs`), so
  it needs a fix there. Reproduced on slowed fakes only (2027-01-01).
- **The same in the picker:** a key pressed right after a resize while it looks for devices, `q`
  included, does nothing until the next key. Once a device opens, the picker drops such keys
  itself (`drop_input_behind_a_resize()`), with two gaps: one that is still held then acts on the
  main screen (Space switches the mode), and F2 quits, as its key code holds a `Q`. Both need a
  resize and a key while the device opens and is read, about 0.1 s on the MVX2U Gen 2.
  Reproduced on slowed fakes on Linux only; macOS runs the same code (2027-01-01).
- After the picker, a key pressed again within a second of the device opening is ignored when it
  is the last one pressed there, and a held one that repeats slower than about three times a
  second still acts on the main screen (2027-01-01).
- When the mode was changed elsewhere within the last second, Enter or Space pressed within about
  50 ms of a wheel step on Gain can switch it back: writing the step finds the change and moves
  focus to Mode first. A click is dropped then (2027-01-01).
- Holding `r` keeps refreshing for 2 to 3 seconds after it is let go (2027-01-01).
- On a failed transfer the MV7 says "HID read failed" where the other models say "HID write
  failed" (2027-01-01).
- A key pressed while a single device is read at startup acts on the main screen once it shows
  (Space switches the mode): ordinary terminal typeahead.
- After a command that failed on a lost device, "it reconnects automatically" can be cut off at
  80 columns. The header says DISCONNECTED.
- The wheel over a preset's Load, Save and Delete does nothing, not even focus.
- A device name typed while the settings are unread is lost by Esc, then `r` (the changelog
  says so), and one whose write fails as busy or disconnected has to be typed again.
- Wide characters (CJK, emoji) in names misalign the picker's serial column and may break a
  popup's border. Long names are cut off.
- With six or more devices at 80x24, the second line on why a device isn't genuine has no room.
- In the picker, `r` and then Enter pressed quickly can open another mic when the selected one was
  just unplugged, as the Enter arrives after the rescan. Nothing is written, and the header names
  the mic that opened (2027-01-01).
- The help overlay's left border loses a cell where it lands on the second half of a 🔒, at a few
  widths from 88 up (2027-01-01).
- The picker scrolls when a row above the selected one is clicked, with more than six devices.
- The armed Factory Reset's click area is two cells too wide. Any click cancels it anyway.
- EQ bars round to whole cells, a few statuses differ in capitalization, and the Info tab's
  list differs on the MVX2U Gen 1 and MV7.
- `pkill` leaves the terminal in raw mode. Under `nohup`, closing the terminal leaves shurectl
  running and using a full CPU core.

## Presets and command line

- `s` drops hand-written comments and unknown keys, and replaces a symlinked or read-only file
  (it writes a new file and renames it). It doesn't fsync.
- "Check it" can show no difference on a card when only the EQ changed, and "press s" is
  suggested while the settings are unread, then refused.
- Cards leave out the Limiter on the MVX2U Gen 1 and MV7, and the Limiter and Compressor on the
  MV7+, for room at 80 columns. The load box lists everything.
- MV7 presets saved by 2.21.2 or older may hold a Mic Position and Tone nobody read, and MV7+
  presets a Shure pulsing theme nobody chose. Nothing in the file says so.
- MV7: when it refuses part of a load and the read after the load fails too, the status names only
  the failed read.
- "Preset may be only partly loaded" shows once: when the device is lost again right after the
  reconnect that said it, the next readback doesn't repeat it (2027-01-01).
- After a load cut short that left Gain Lock off, switching the lock on and off again by hand and
  then having another load cut short still says to turn Gain Lock on. Only the advice is wrong.
  MVX2U Gen 2, MV6 and MV6 Gen 2 (2027-01-01).
- MV7 in demo mode: loading an Auto preset also takes its gain, EQ, Compressor and Limiter, which
  show after a switch to Manual. The load box leaves them out, as a real MV7 isn't sent them.
- A gain that Auto Level moves would be saved as the preset's gain for Manual. Whether the MVX2U
  Gen 1 or MV6 reports one is unconfirmed; the load box shows it "(in Manual)".
- A hand-edited preset: a name with a newline or escape character is printed as it is by
  `--preset`, and a sixth EQ band and unknown keys are ignored without saying so.
- `--json` with bad arguments prints clap's plain text and exits with 2, not JSON.
- `--gain 24.96` sets 25 dB: it rounds to a tenth before rounding down to the model's step.
- `--json` prints gain digits off the step grid as the device holds them.
- `--preset` with an unusable config folder gives only the cause and the path.
- `--preset N --json` leaves out which saved settings were skipped ("Mute Button not loaded: …").
  The settings it prints are the device's own (2027-01-01).

## Tools, tests and CI

- `shurectl-probe`: loses its log on an unplug, opens the first interface on Windows, and
  labels known addresses `*** NEW ***` on some models.
- The scenario runner accepts lines that check nothing. `nav-focus-ring`,
  `busy-device-sends-nothing`, `write-failed-keeps-screen` and
  `auto-level-step-keeps-moving-gain` check less than their names say.
- No automated test runs the real event loop, so none checks that the meter stops when the mic is
  unplugged, or that a key held since the picker is passed on to it (2027-01-01).
- No test covers `q` after an Enter on a prompt that has gone or is hidden below 80x24, nor Ctrl+C
  there; when `cli.rs::write()` says "Mute is unchanged"; or `s` on a slot whose file has just
  gone (2027-01-01).
- `stale.yml` has `debug-only: true`.
- The readme's udev rule URL uses `master`; it was opened and works.
