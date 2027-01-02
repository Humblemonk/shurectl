# Changelog

What changed in each shurectl release, newest first. Only changes you can see or feel are
listed; internal refactors, test work and CI changes are left out. To check which version you
have, run `shurectl -V` or open the Info tab.

Releases that need you to do something after upgrading have an **Upgrading** note.

## 2.21.3 — 2027-01-01

A bug-hunt release: resizing the terminal no longer makes shurectl show the device as
disconnected, a sound system that sends no audio no longer freezes it, the MV7 keeps its Mic
Position and Tone through Manual mode, and preset files changed while shurectl is open are
shown before anything overwrites or deletes them.

**Upgrading:** MV7+ presets saved by earlier versions may hold the Shure pulsing theme though
you never chose it. If loading one changes your theme, choose yours on the LED tab and save the
preset again.

### Fixed

- Resizing the terminal could make shurectl show a connected device as disconnected, over and
  over while the size kept changing. Linux, all models.
- If the sound system listed the mic but sent no audio from it, shurectl froze while starting
  the level meter, at launch or after `r` or a replug, and couldn't mute or quit. It now keeps
  working and says the meter is unavailable. Linux, all models.
- A mute sent while the mic only showed as disconnected kept showing ON after it was unplugged,
  until shurectl had read it again after a replug, though a replug can unmute it. All models.
- When `r` or a change such as a gain step failed because another shurectl was using the device,
  Mute kept showing ON, though the other one might have unmuted the mic. It now shows OFF until
  it's read, and after such an `r`, changes other than Mute wait for one that works. All models.
- Right after a Factory Reset, `s` saved the erased settings as a preset, and Mute could still show
  ON. Saving, loading and changes other than Mute now wait until the device is back, and Mute shows
  OFF until it's read. MVX2U Gen 2, MV6 Gen 2 and MV7+.
- A preset saved on an MVX2U after loading one from a mic with a Playback Level kept that level,
  and set it on the next mic that has one. It's no longer saved there, and ignored in presets
  that already hold it.
- The device picker cut off why a device can't be opened, such as "Permission denied", in narrow
  terminals. It now says that first. All models.
- Opening a device the picker showed as Busy or "Can't open" kept the old reason on screen, for up
  to 5 seconds, as if Enter had done nothing. It now says "Opening …". All models.
- The device picker kept one device's error on screen after you selected another, so a genuine mic
  could read as "Not a genuine Shure device". All models.
- Opening a device unplugged since the picker listed it now says to press `r` to rescan, instead of
  naming a command line option. All models.
- A preset load that failed partway didn't say so once the device was back. It now says the preset
  may be only partly loaded, and if that left Gain Lock off, until loading it works. All models.
- Holding Enter in the device picker carried on into the main screen once the device opened, also
  when it opened by itself after you plugged it in, and switched Mode and other settings there. It
  now does nothing until you let go. All models.
- A key pressed while the picker opened a device, right after resizing the terminal, acted on the
  main screen with the next key you pressed, and a `q` didn't quit. Linux and macOS, all models.
- Holding Enter, or pressing it twice quickly, went straight through the question before a Factory
  Reset and the load box, so a preset that switches 48V on could load unread. Enter now confirms
  only when pressed on its own. All models.
- Holding an arrow key on Gain or a monitor level kept moving it after you let go, when the device
  took longer to answer than the key took to repeat (not yet checked on a slow device). It now
  stops with the key. All models.
- MV7+: a preset load followed by `--mode` or `r` could fail to read the settings back, or show a
  setting such as HPF as Off when it wasn't (not seen on an MV7+, only in a simulation with the
  delays measured on one). shurectl now waits for the mic's late replies first.
- MV7: after the Limiter couldn't be read, loading a preset could switch it on and say "Limiter not
  loaded". The status now says what was loaded.
- The load box now names a saved setting that may be skipped because it couldn't be read, where it
  could say that loading changes nothing. MV6, MV7 and MV7+.
- When the preset folder, or the `shurectl` folder it is in, couldn't be created or opened, all four
  slots said "Unreadable file" and offered to delete it. They now name the folder. All models.
- MV7: when the mic refused `--mute on` or `--mute off`, the error said its settings couldn't be read
  back. It now says the mute is unchanged.
- Preset cards cut off a long line without a sign in narrow terminals. It now ends in "…". All
  models.
- When a setting can't be read, the status bar now names it first, before narrow terminals cut it
  off, and on the MV7 by its name instead of a command such as `getBlock 1F`. All models.
- With two mics of the same model connected, the level meter and gain check could listen to the
  other one, without saying so, when the sound system didn't list the open one's input. All
  models.
- Ctrl+D deleted a preset, Ctrl+S saved over one, and Ctrl+L and Ctrl+H changed a value, as if
  Ctrl weren't held. Letters pressed with Ctrl now do nothing, except Ctrl+C and Ctrl+Q. All
  models.
- MV7: switching to Manual and back to Auto Level set Mic Position and Tone back to their
  defaults, on the screen and on the mic. The ones you last had are now kept (unconfirmed on
  an MV7). They're still forgotten when shurectl closes in Manual, and when `--mode` switches.
- MV7: after a start in Manual, where the mic doesn't report Mic Position and Tone, presets and
  `--json` held Near and Natural whatever the mic had, and loading such a preset on an MVX2U set
  them there. They're now left out until known. Presets saved before may still hold them.
- MV7: `--monitor-mix +1` and `+2` did nothing at 0%, as the MV7 stores 1% and 2% as 0%. They now
  go on to the next level it stores (unconfirmed on an MV7).
- MV7: a preset or `--monitor-mix` with 1% or 2% said it set that, though the MV7 stores 0%. Both
  now say 0%.
- `--json` could print a gain such as 24.3 dB as 24.299999237060547. All models.
- `--preset` with `--json` printed the mute state from before the load, though switching the mode
  might change it (not seen on any mic). It now reads it again after a switch. All models but the
  MV7, which already did.
- `--mode auto --gain 20` in Manual said the mic is in Auto Level. It now says that `--mode`
  switches it there. All models.
- Preset files edited by hand, or saved by another shurectl, while shurectl was open didn't show
  until a restart, `s` and `d` overwrote or deleted them unseen, and a rename put the old
  settings back. They're now read again when you open the Presets tab, or press `s`, `d` or
  Enter on a preset. If one has changed, `s` and `d` show it first and ask you to press again,
  a rename keeps the file's settings, and renaming a deleted preset doesn't bring it back. If a
  rename finds a mistake in the file, it leaves the file alone and the card says so. All models.
- A preset file with a mistake in it, or that couldn't be opened, was only called unreadable.
  Its card on the Presets tab and the startup warning now say what is wrong and on which line.
  All models.
- When saving, renaming or deleting a preset failed, the status didn't say why, such as
  "Permission denied". It now does. All models.
- Preset cards said "Manual" before the gain on some models only, listed Mic Position after Tone
  on the MVX2U, and left out HPF in Auto Level on the MVX2U Gen 2. They now read alike, and a
  Manual preset starts with its gain.
- Renaming a mic whose name holds characters shurectl can't send, such as "é", dropped them
  without saying so, and a name of only such characters was sent empty. The editor now opens
  without them, and an empty name is refused. All models but the MV7.
- A hand-edited preset without `monitor_mix` set Monitor Mix or Mic Level to 0%. It now
  leaves the level as it is. All models.
- The LED tab showed the Shure pulsing theme when shurectl didn't know which one was set, as
  the MV7+ doesn't report it, and saved it in presets and printed it in `--json`. It now
  shows "Unknown" until you choose one, and leaves it out of both. MV7+.
- The gain check kept saying the gain was right after you changed it, and didn't warn that it
  had heard the default input when it found nothing to change. It now says "Gain changed:
  check again.", and gives the warning. All models.
- Turning the mouse wheel over Gain started a running gain check over even when the step wasn't
  sent, as the device had just been changed elsewhere. All models.
- A preset load or Mic Preset that stopped a gain check had its own message replaced by the
  one about the check. The status bar now shows both. All models.
- After the system's audio server restarted, the level meter stayed empty until a restart of
  shurectl. `r` now starts it again (unconfirmed with a real restart). All models.
- When a device error or a mode change left the settings unread, "press r to retry" could be
  cut off at the end of the status bar. It now comes first. All models.
- Pressing Enter on a new device name while the settings were unread threw away what you
  typed. The name now stays open; `r` needs it closed first, so copy a long one before you
  press Esc. All models but the MV7.
- On Windows, characters typed with AltGr, such as `@` on a German keyboard, didn't go into
  names. They now do (unconfirmed on Windows). All models.
- The load box listed EQ band changes without saying that they aren't heard in the preset's
  mode. They're now marked "(in Manual)" or "(in Advanced tone)". Both MVX2U and the MV6 Gen 2.
- The line across the EQ band bars sat a little off 0 dB. Both MVX2U and the MV6 Gen 2.
- MV7: the Summary cut off "High Pass + Presence Boost" in narrower terminals. The Summary now
  reads "HP + Presence"; the EQ tab still spells it out.
- The device picker's `shurectl --device …` tip didn't work for a serial with spaces. It's
  now quoted, and left out when it doesn't fit.
- Two shurectl saving the same preset at the same moment could make one of the saves fail.

## 2.21.2 — 2026-12-14

A Factory Reset waiting for Enter now closes when a setting changes on the device, and the
MV7's preset load box no longer lists a Monitor Mix change that loading wouldn't make.

### Fixed

- A Factory Reset waiting for Enter stayed armed when a setting changed on the device, such
  as a press of its mute button: the status bar's warning gave way to the change, but Enter
  still reset the device. The change now cancels the reset, and the status bar says so.
  MVX2U Gen 2, MV6 Gen 2 and MV7+.
- MV7: the preset load box listed a Monitor Mix change between 0%, 1% and 2%, which the MV7
  stores the same way, so loading changed nothing. It now says the preset matches the device.

## 2.21.1 — 2026-12-07

If shurectl can't read your device's settings when it connects, it now tells you which
firmware the device is on and suggests updating it.

### Changed

- When shurectl couldn't read some settings on connecting, nothing showed the firmware
  version: the Info tab that shows it stayed locked. Now the "Settings not read from the
  device yet" screen shows it and says to update the firmware in the MOTIV app if `r`
  doesn't help. The command line's message names the version and says to install any
  firmware update the MOTIV app offers, then try again. A read that fails later, after
  one worked, says nothing about firmware. All models.

## 2.21.0 — 2026-12-04

A bug-hunt release: a Factory Reset or preset load waiting for Enter no longer survives an
unplug or a mode change made elsewhere, and any key cancels it in a too-small terminal; MV7+
presets load each saved setting; and many smaller fixes to what the screen and the command
line say.

### Fixed

- A Factory Reset or preset load waiting for Enter stayed open when the device was
  unplugged, and after it reconnected the status no longer warned, so one Enter erased the
  device or loaded the preset. It also stayed open when the mode was changed elsewhere,
  such as in MOTIV. Both now close the prompt. All models (Factory Reset on the MVX2U Gen 2,
  MV6 Gen 2 and MV7+).
- In a terminal smaller than 80×24, keys couldn't cancel a Factory Reset or preset load
  waiting for Enter, so an Esc pressed there was lost and the next Enter after enlarging
  the window could erase the device or load the preset. Any key there now cancels it. All
  models (Factory Reset on the MVX2U Gen 2, MV6 Gen 2 and MV7+).
- A hand-edited MV7+ preset holding only some Reverb or LED settings said it loaded but
  sent none of them, and one holding the Reverb switch or LED Behavior also wrote the other
  Reverb or LED settings from the screen. Each saved setting now loads on its own. MV7+.
- Pressing ←/→ or scrolling past either end of a slider sent the same value to the device
  again. It now sends nothing. While the settings aren't read or the device is
  disconnected, the status still says why nothing was sent. All models.
- With Gain Lock on, ←/→ on Gain did nothing and said nothing. The status now says "Gain is
  locked — turn Gain Lock off first." MVX2U Gen 2, MV6 and MV6 Gen 2.
- After `r` on an MV7+ Custom color slider that the refresh hid, focus stayed on the hidden
  slider, and ←/→ still changed its color. Focus now moves to a control you can see. MV7+.
- A device name of only spaces was written to the device. It's now refused, like an empty
  name. All models but the MV7.
- While you were typing a name, the status could say "press r to retry", though `r` goes
  into the name. It now says to press Esc first. All models.
- Below 80×24, `q` quit while keys were being ignored after losing the device closed what
  you were doing, and Ctrl+Q quit while a name was being edited. Neither does now. All
  models.
- While keys were being ignored after losing the device closed what you were doing,
  releasing a mouse button pressed earlier stopped ignoring them, so the next key acted.
  Now only a click or a wheel step does. All models.
- On the MV7 Info tab, Enter and Space did nothing while connected but showed a refusal
  while disconnected or before the settings were read. They now do nothing either way. MV7.
- The gain check could count a sound from its first half second, such as the click of the
  key that started it. It now counts only what it hears after that. All models.
- The Level meter showed full scale as `+0.0` and the gain check as `0.0`. Both now show
  `0.0`, and a `+` only above full scale. All models.
- Refusing to save over an unreadable preset from its name row said to press `d`, which
  only works on the row below. It now says to press `↓`, then `d`. The help overlay says
  where Delete preset works, too. All models.
- Preset cards showed values as saved rather than as they'd load on your device, such as
  60 dB for a gain your device tops out at 36 dB. They now show what a load would set. On
  the MV6 and MV7+, a preset saved in Auto Level now shows "Auto" instead of a gain it
  doesn't use. All models.
- The MV7's Live Meter and Night Mode now show as ON/OFF switches with `[Enter] toggle`, as
  every other switch does, instead of `[ ON ]` with `[Enter] cycle`. MV7.
- On the MVX2U Gen 2, the Main tab's Summary now shows EQ (Flat or Custom) in Manual, and
  the Info tab says which features work only in Manual or only in Auto. MVX2U Gen 2.
- On the MVX2U Gen 1 EQ tab, the EQ switch now lights up when focused and shows its key.
  MVX2U Gen 1.
- Text cut off at 80×24 or in narrow windows: the MV7 EQ tab's last preset name, the MV6
  Gen 2 help overlay, the "in the MOTIV mobile app" note on the Info tab's Firmware row with
  long version numbers, and the key hint after a long device or preset name. Each now
  fits or drops out whole.
- On the MV7 and MV7+ LED tab, a focused value turned lime. It stays white, like other
  values.
- From the command line, combined with `--mode toggle` or a relative step, a value that
  can't be set, such as an out-of-range gain, first waited for another shurectl to free the
  device, and if it never did, failed without naming the bad value. It's now refused
  straight away. All models.
- On the MV7, an error from the command line ran straight into "Mute is ON." without a
  period between them. MV7.
- `--demo` together with `--list` ignored `--demo` and listed real devices. It's now an
  error.

## 2.20.0 — 2026-11-29

The header now says when a firmware update is out, a device shurectl loses touch with no
longer shows Muted when the mic may be live, a failed `r` no longer throws away the settings
on screen, and a gain step right after a mute button press is no longer dropped.

### Added

- When newer firmware is out for your device, the header shows `[↑ UPDATE x.y.z]`. Click
  it, press `u`, or press Enter on the Info tab's Firmware row to see the installed and
  latest versions and how to update with the MOTIV mobile app; `u`, Esc or a click closes
  it. MVX2U Gen 2, MV6, MV6 Gen 2 and MV7+.

### Fixed

- If `r` couldn't read the device while it stayed connected, the TUI switched to the
  "Settings not read" screen and moved you to Mute, so your next Enter toggled Mute instead
  of the control you were on. Your settings, tab and focus now stay; Mute shows as OFF until
  the device answers, and changes other than mute wait for an `r` that works. All models.
- Pressing the device's mute button and then stepping Gain, Monitor Mix (Mic Level) or
  Playback Level within a second ignored the step. It now goes through. All models.
- When shurectl couldn't read the mute and showed Mute as OFF, the next read of a muted
  device said "Mute → ON (changed on the device)", as if something else had muted it. It
  now says "Mute read: ON". All models.
- If `r` couldn't read a device that had been unplugged and plugged back in, the screen
  kept the settings and Mute from before. So did a device plugged back in that couldn't be
  opened, which could show Muted while the mic was live. Both now show "Settings not read"
  with Mute OFF until the device reconnects. If it can't be opened, the screen says it
  isn't connected and offers no Mute, which couldn't reach it, and the status says why
  ("Can't open …") and keeps saying so while shurectl retries, instead of "Couldn't read
  the settings". All models.
- If a muted device was unplugged and plugged back in faster than shurectl noticed, the
  screen could keep showing Muted until it reconnected, though the replug may have unmuted
  it (seen on the MVX2U Gen 2; unconfirmed on other models). A device shurectl loses touch
  with now shows Mute OFF until it reconnects, and the status says "when plugged back in"
  only when it's really unplugged. All models.
- While the device showed as disconnected, a gain or level step was sent from the value
  last read, with no read first, and other changes were tried and failed. Now nothing but
  Mute is sent until it reconnects, and the status says so ("Nothing sent: … is
  disconnected"); the settings stay on screen and `s` still saves them. Mute is still
  tried, so a device that is really still connected can always be muted. All models.
- After plugging the device back in while you were typing a name, the status said to press
  `r` while `r` was being ignored. It now says to press Esc first. All models.

## 2.19.0 — 2026-11-21

A Stream Deck mute button now mutes even when the rest of its command fails, shurectl copes
better when another shurectl is using the device, and a gain step or replug can no longer
leave the screen showing the wrong gain or mute.

### Fixed

- `--mute on` or `--mute off` combined with another option, such as `--mute on --gain 30`,
  now always mutes or unmutes first. Before, if reading the device failed or another option
  was refused, the command stopped before the mute was sent and the mic stayed live. All
  models.
- When a command with several options fails partway, the error now says which options were
  applied and which weren't sent.
- If another shurectl kept the device busy, a change or preset load in the TUI used to
  freeze the screen for about 10 seconds before it said your settings couldn't be read. It
  now gives up after 5 seconds, puts the screen back as it was, and asks you to press `r`,
  since the other shurectl may have changed your settings meanwhile. A mute or unmute that
  finds the device busy shows Mute as OFF, as shurectl does whenever it can't be sure the
  mic is muted. `r` no longer reconnects on it.
- While another shurectl holds the device, the TUI now keeps responding. Before, it stopped
  for as long as the other one held it. Only something you do, such as a change (mute
  included), `r` or starting shurectl, waits up to 5 seconds for its turn; on the screen
  that says another shurectl is using the device, `r` tries for a second. Plugging the mic
  back in while another shurectl holds it shows that screen instead of freezing.
- `--device` with a printed serial now says another shurectl was busy, instead of that no
  device has that serial. The device picker and `--list` say a device was busy instead of
  leaving its name blank or showing its USB serial without saying why, and wait a second
  for it, not 5 or 10.
- Two `--mute toggle` presses close together, such as a double press on a Stream Deck
  button, could both read the same mute state and both unmute, leaving the mic live. Each
  toggle now finishes before the next one starts, on all models; tested fixed on the MVX2U
  Gen 2, unconfirmed on the others. `--mode toggle`, and steps such as `--gain +1`, now
  also finish each run before the next one starts.
- On Linux, two shurectl started differently, such as one with `sudo` or from a cron job or
  hotkey daemon beside the TUI, could still read each other's replies and get settings
  wrong. They now always take turns.
- If shurectl couldn't read your mic's settings when it started, the screen showed default
  values as if they were your mic's, such as 48V OFF. Now, if another shurectl is using
  the device, it says so, shows no controls, and reads your settings by itself as soon as
  the other one is done. If reading failed for another reason, it shows only Mute and asks
  you to press `r`. All models.
- When a mode switch went through but the device was unplugged while shurectl read it
  afterwards, the screen went back to the old mode while the status said it had switched.
  It now shows the new mode. The same holds for the MV7's Mic Position and Tone.
- A click or scroll that shurectl ignores because the screen changed under it, while a
  mouse-wheel change was being written, now says so in the status bar.
- A gain or level change from the keyboard, wheel or a click within a second of your last
  one, after a script or Stream Deck had changed that value, stepped from the old value:
  with the gain at 27 dB on screen and 12 dB on the mic, → set 28 dB. Now shurectl reads
  the mic first, shows its value with "(changed on the device)", and writes nothing; the
  next press steps from it. If the mic doesn't answer that read, the step isn't sent and
  the status asks you to press again. The MV6's Playback Level can't be read this way, so
  it steps as before. All models.
- If you plugged the mic back in and shurectl couldn't read its settings, the screen kept
  showing the ones from before the unplug, including Mute ON while the mic was live: a
  replug unmutes it (tested on the MVX2U Gen 2; unconfirmed on other models). It now shows
  only Mute, as OFF until shurectl reads it, and asks you to press `r`, as it does when the
  first read at startup fails. All models.
- On the MVX2U Gen 2, MV6 and MV7+, pressing `Enter` on Mode twice, to switch to Auto Level
  and back, unmuted a muted mic: the first press moved focus to Mute. Focus now stays on
  Mode. A mode switch that fails also leaves focus on Mode on every model.
- A gain read from the device above its maximum, such as 100 dB, is no longer shown, so
  the next step can't jump to the maximum gain. shurectl asks the mic again once, and says
  it couldn't read the settings only if that second answer is out of range too or doesn't
  come. All models; whether an MVX2U
  Gen 1 or MV6 can report such a gain in Auto Level is unconfirmed.
- Renaming the device and Factory Reset now wait until shurectl has read your settings,
  like every other change except mute. Before, both went through while the settings were
  unread.
- `shurectl --list | head -1`, or any command whose output is cut off early, no longer
  crashes with a "Broken pipe" message.
- A preset file that couldn't be read showed as an Empty slot, and `s` saved over it. Its
  card now says the file couldn't be read, `s` leaves it alone, and `d` deletes it.
- A preset rename that couldn't be saved kept showing the new name, and preset file errors
  said "Device error". The old name comes back, and the error says "Preset file error".
- The gain check's suggestion now warns when it listened to the system default input,
  which may not be the Shure.
- On the MV7, `--mute status` waited 10 seconds instead of 5 while another shurectl held
  the device. `--device` with a printed serial now waits 5 seconds in all, not 5 per busy
  device.
- A failed `r` no longer repeats the same error twice, and says to press `r` again. If the
  mic is unplugged while shurectl reads it, the status says it reconnects when plugged
  back in.
- Help lists `f` (Flatten EQ) only on models with the 5-band EQ, and says when it works.
  The Info tab lists Gain Lock on the MV6 and MV6 Gen 2. The Factory Reset prompt and the
  demo mode status now fit an 80-column terminal, with the key hints never cut mid-word.
- After an unplug, the level meter clears at once instead of showing the last readings for
  up to 3 seconds.
- A preset name can be 40 characters of any kind; names with accents or other non-ASCII
  letters used to stop short. An empty preset name is refused instead of saved.
- `--device` with `--list` or `--demo` is now an error, instead of being ignored.
- The Info tab describes the MVX2U Gen 1 and Gen 2 EQ by its range and steps, and the EQ
  tab's key hint says Enter adjusts too.

### Upgrading

- On Linux, quit any shurectl still running from before the upgrade, such as an open TUI,
  and start it again. An older one and a 2.19.0 one don't take turns at the device.

## 2.18.1 — 2026-11-19

Running shurectl twice at once, such as the TUI and a Stream Deck button, no longer mixes up
your settings, and clicks and focus do what you'd expect.

### Fixed

- Two shurectl running at the same time could read some of your settings wrong. On Linux,
  the EQ bands came back at 0 dB and the firmware as Unknown, with no error, and a preset
  saved then kept those values. The two now take turns at the device, so a Stream Deck
  press may wait a moment while the TUI reads; after 5 seconds it gives up and says another
  shurectl is busy with the device. Seen on the MVX2U Gen 2 under Linux, where 60 reads at
  once after the fix all came back right (2026-11-19); whether macOS and Windows were
  affected is unconfirmed.
- Changing the mode outside shurectl, in MOTIV or with a Stream Deck button running
  `shurectl --mode`, no longer moves you off the control you're on. Focus used to jump from
  Mute to Mode, so your next `Enter` switched the mode back instead of muting. It now moves
  only when your control disappears in the new mode, such as Gain in Auto Level.
- Clicking an option now picks the one you click, in strips such as Input Mode and Mic
  Preset and in cards such as Compressor, HPF, Reverb Type and the MV7's EQ. A click used to
  step to the next option whichever you clicked: clicking the already-active Manual switched
  to Auto Level, and clicking Heavy set the Compressor to Light. Clicking the active option,
  or a strip's label, now changes nothing.
- When a mode switch goes through but shurectl can't read the device afterwards, it now says
  the mode was switched, in the TUI and from `shurectl --mode`, so a script doesn't take the
  error to mean nothing changed and switch back. On the MVX2U and MV6, the TUI also says to
  press `r`, instead of a plain "Mode → Manual" while the arrow keys did nothing.
- On the MV7, a Mic Position or Tone you change in MOTIV while shurectl runs now shows, and
  changing the other one in shurectl no longer puts yours back. Not yet tested on an MV7.
- If a counterfeit device reports the same USB serial as your genuine one, the genuine one
  now reconnects after a replug and shows as unplugged when it is (unconfirmed on
  hardware). With only counterfeits connected, the one-shot commands say why they won't
  open them instead of asking for `--device`.

### Upgrading

- If you install with `cargo install`, you now need Rust 1.89 or later: run `rustup update`
  if the build says your Rust is too old. The AUR package, Homebrew and the prebuilt
  downloads need nothing.

## 2.18.0 — 2026-11-16

### Changed

- A counterfeit "MV7+" that uses the original MV7's USB ID is no longer opened. shurectl
  lists it on its device picker and in `--list` and says why, instead of failing to read its
  settings. Plug in a genuine Shure device and it opens as usual.

## 2.17.1 — 2026-11-14

Dependency updates. No user-facing changes.

## 2.17.0 — 2026-11-02

With no device connected, shurectl waits for one and opens it when you plug it in, instead
of starting demo mode.

### Added

- Started with no device connected, shurectl waits on its device picker and opens your mic
  a few seconds after you plug it in. If several are plugged in by then, or it can't be
  opened yet, they're listed and you pick one as usual. Press `q` to quit.

### Changed

- shurectl no longer starts demo mode when it finds no device, or can't open the one it
  finds. The demo always showed an MVX2U whatever mic you had, hid the reason behind the
  TUI, and never connected a mic plugged in afterwards. A device that can't be opened now
  prints why, and shurectl exits. Run `shurectl --demo` to try the UI without a device.

## 2.16.0 — 2026-11-01

Loading a preset shows what it would change before it loads, and the level meter listens to
the device you opened, not your system's default input.

### Added

- Loading a preset first shows what it would change, such as `Gain : 24 dB → 40 dB`, in a
  box over the Presets tab, so a preset can't surprise you with a much louder gain. Press
  `Enter` or click Load to load it, and `Esc`, any other key or a click outside the box to
  cancel. Phantom power switching on shows in amber. A setting the device uses only in the
  other mode is listed too, such as `Gain : 24 dB → 60 dB (in Manual)` for a preset saved
  in Auto Level, because loading writes it, and the device uses that gain once switched to
  Manual (tested on the MVX2U Gen 2 and MV6 Gen 2; unconfirmed on other models).
  `--preset` still loads straight away.

### Changed

- The level meter, and the gain check with it, listens to the device you opened instead of
  your system's default input, so the Shure no longer needs to be the default. With two mics
  connected, it hears the one you picked. The Info tab's new Meter Input row names the input
  it listens to, or says "System default input" when it can't find the device's own, as on
  Linux without PipeWire or PulseAudio. Tested on the MVX2U Gen 2 under PipeWire;
  unconfirmed on macOS and Windows.
- With no audio to show (the device unplugged, or before the first reading), the level
  meter keeps its peak box and dB scale and shows `---`, instead of one empty bar over the
  whole area.

## 2.15.0 — 2026-10-31

Scripts, hotkeys and Stream Deck buttons can change more without the TUI, and read the
device's state as JSON. A gain check helps set your gain, and with several devices connected
you pick which one to open.

### Added

- Gain check: in Manual mode, select the Level meter on the Main tab (it comes after Gain)
  and press `Enter`, or press `g`, then speak normally for 10 seconds. The Summary makes way
  for a Gain check card: a countdown, then your loudest peak and a gain to try, aiming for
  peaks around -12 dBFS, or that the gain looks right. It changes nothing itself: set the
  gain with the arrow keys while the card shows it beside the suggestion, then check again.
  `Esc` closes it. It listens through the level meter, so the Shure needs to be your
  system's default input. It assumes a gain change moves your peaks by the same number of
  dB, which is unconfirmed on hardware, and the compressor and limiter change that.
- With more than one device connected, shurectl asks which one to open, showing each one's
  model, device name and serial, instead of starting in demo mode. Use `↑`/`↓` and `Enter`,
  or click a device twice. A device that can't be opened (MOTIV holding it, say) shows why.
  `--device` with the serial it shows skips the question.

- `--json` prints the device's state as one line of JSON: its model, mute, firmware, serial
  and device name, and its settings with the names and values a preset file uses (EQ gains
  in dB). When the device can't be opened or read, or a change fails, it prints
  `{"error": …}` and exits with status 1.
- `--mode auto|manual|toggle`, `--gain`, `--monitor-mix` and `--playback-mix` change those
  settings without the TUI, to a value or by `+N`/`-N` steps like the arrow keys. They can
  be combined, and each is refused with the reason where the TUI wouldn't make the change,
  such as gain in Auto Level mode. A refused command normally changes nothing. The one
  exception is a flag refused after `--mode` switched modes: the flags before it stay
  applied, and the error says so. On an MV6 that doesn't answer its Playback Level read
  (unconfirmed on that model), `--playback-mix` is refused and `--json` leaves it out.
- `--device` also takes the serial `--list` shows, which stays the same when a mic is
  replugged, unlike its path.
- The MV7 has a Limiter on the Dynamics tab, in Manual mode. The setting comes from Shure's
  DSP settings file and is unconfirmed on a real MV7. If the mic doesn't answer it, only the
  Limiter shows as unavailable.

### Changed

- On the MV7+, the readback now checks that the Playback Level reply really is the Playback
  Level, as confirmed on firmware 1.6. If shurectl can't read your MV7+, update its firmware
  in MOTIV first.
- Mute works before the device's settings have been read, in the TUI and with `--mute`, and
  the TUI keeps reading the mute state then (a press of the mic's own button shows on the MV6
  Gen 2 and a tap on the MV7+'s touch panel, tested under Linux; unconfirmed on other
  models), with the status still saying the settings aren't read. Other changes still wait
  for a readback. A mute the device can't confirm shows as OFF, never as Muted while the mic
  may be live.
- `--mute on` and `--mute off` send one command without reading the device first, and
  `--mute toggle` and `--mute status` read only the mute state.
- The TUI follows mode, gain, Monitor Mix and Playback Level as it follows mute: changed from
  a script, a Stream Deck or MOTIV, each shows within a second, and a mode change re-reads
  every setting. Before, the next arrow key stepped from the old value. Tested on the MVX2U
  Gen 2, MV6 Gen 2 and MV7+; unconfirmed on other models.
- `--mute` and `--preset` now make their change the same way the TUI does. A preset load
  the device partly refuses exits with status 1.

### Fixed

- **MV7:** → on Monitor Mix at 0% moves to 1% instead of failing with "The MV7 rejected"
  and staying at 0%. The mic stores 1% and 2% as 0% and refuses a change that changes
  nothing. Found in review and on the fake device; not seen on hardware.
- `--mute` and `--preset` no longer act on the connected device when given with `--demo` or
  `--list`; the combination is refused.
- A readback (`r`, a reconnect, or the start of a command-line run) no longer takes a report
  meant for something else as an answer: one left over from earlier (an extra ack after a
  write, the late reply to a read that timed out), or, on Linux, a reply to a shurectl
  running alongside. That shifted every answer after it and left the last setting read (the
  MV7+'s serial number, say) at its default. Found in review and on the fake device; not seen
  on hardware.
- On an MV6 that doesn't answer its Playback Level read, the TUI shows it as Unknown and
  leaves it alone: arrow keys, the wheel and preset loads don't change it. Before, it showed
  0%, and an arrow key wrote from there. Found in review; not seen on hardware.

Thanks to @plyrthn (#58) and @joelgaff (#126), whose pull requests inspired
these. Also thanks to @mike-callahan for his thorough MV7+ investigation.

## 2.14.2 — 2026-10-23

Mute follows the mic's own button, and presets leave mute alone.

### Changed

- Mute follows the mic: when you mute or unmute with the mic's own button, shurectl shows
  it within a second, without pressing `r`. shurectl reads the mute state once a second.
  Tested on the MV6 Gen 2; unconfirmed on other models.
- Presets no longer save or change mute. Loading a preset never unmutes a muted mic, or
  mutes a live one. Presets you saved before keep working; the mute state in them is
  ignored. The Mute Button setting (Works / Ignored) is still saved.

## 2.14.1 — 2026-10-20

The Info tab says whether your firmware is up to date.

### Added

- The Info tab's Firmware row says "Up to date", or which newer version Shure has released
  and that it's in the MOTIV app. shurectl looks this up in Shure's online firmware archive
  at startup; without a connection, the row shows only your version, as before. Not on
  the MV7, whose firmware reports its version differently from the archive, or the MVX2U
  Gen 1, whose version format is unconfirmed.

## 2.14.0 — 2026-10-20

The MV7+ works again on firmware older than 1.4.0.

### Fixed

- **MV7+:** on firmware older than 1.4.0, shurectl reads and changes the mic's settings
  again, and `--mute` works. Since 2.13.1 it refused every change with "Couldn't read a
  setting: no usable reply to Mute Button", because that firmware doesn't have the Mute
  Button setting.

### Changed

- **MV7+:** the Mute Button setting needs firmware 1.4.0 or newer. On older firmware, the
  Summary and the Mute Button card say so, and the card shows your firmware version. Update
  the mic with Shure's MOTIV app to use it.
- **MV7+:** if shurectl can't read the Mute Button setting, it shows Unknown and can't be
  changed, instead of blocking every other setting. Presets neither save nor load it then,
  and a preset load says it was left out.

## 2.13.2 — 2026-10-17

Clearer errors when shurectl can't read a setting.

### Changed

- When shurectl can't read every setting from the device, the status bar now names the
  setting, such as "Couldn't read a setting: no usable reply to Mic Level at feature 0x01
  0x86 (prefix 0x00)", instead of showing only the address. Please include that message
  in a bug report.

## 2.13.1 — 2026-10-16

Safety fixes: what's on screen now always matches what the device has.

### Fixed

- After a write that failed, shurectl no longer rolls the whole screen back to an old copy.
  It undoes only a change that clearly didn't reach the device, and otherwise reads the
  device again. Before, a preset load or Flatten EQ that stopped partway could leave the
  screen showing Muted while the mic was live.
- If shurectl can't read every setting from the device, it says so ("Couldn't read a
  setting") and refuses changes until a full read succeeds, instead of showing defaults
  such as 36 dB gain. Press `r` to retry. A gain step from that default could make the
  level jump.
- Loading a preset writes only the settings the preset saved, rather than filling the gaps
  from what's on screen.
- Presets saved on the MVX2U Gen 2 no longer switch its EQ bands off. Only the MVX2U Gen 1
  has per-band on/off switches, and only it saves or receives them.
- A preset without a Playback Level leaves your current Playback Level alone.
- Scrolling the mouse wheel and then pressing a key writes the scrolled value first, so
  each change is handled on its own.

## 2.13.0 — 2026-10-16

### Changed

- Every model now fits a standard 80×24 terminal. The header and tab bar are one row each,
  Mode and Mute sit side by side on the Main tab, and the preset cards and help overlay are
  more compact.
- In a terminal smaller than 80×24, shurectl shows the current size and the size it needs.
  Only `q` and `Ctrl+C` work there, and mouse clicks are ignored.
- Dynamics cards wrap onto more rows instead of cutting off their titles. On a wide
  terminal the MV7+ shows two rows of three.
- A focused control's key hint is left out when it doesn't fit, rather than being cut off
  mid-word.
- Shorter labels so warnings fit: Config Lock reads "⚠️ Changes ignored" (MVX2U Gen 1,
  MV7), Phantom Power is labelled "48V:" (MVX2U Gen 1 and Gen 2), and a Mic Preset that
  doesn't match any preset shows "(custom)" (MV6 Gen 2).

## 2.12.0 — 2026-10-15

### Fixed

- **MV7:** loading a preset no longer stops at the first setting that was already correct.
  It sends only the settings that differ, skips one the mic refuses (and names it in the
  status bar, marked "(locked)" if Config Lock is on), and loads the rest.
- **MV7:** `shurectl --mute on` succeeds when the mic is already muted.
- **MVX2U Gen 1 and Gen 2:** 48V phantom power is now saved only in presets made on these
  two models, so loading a preset from another model can't switch phantom power off under
  a condenser mic. Presets saved before 2.12.0 still apply the value they contain.
- If reading the device's settings failed at startup or on reconnect, changes and preset
  saves are refused until you press `r`, so nothing is written based on guessed values.

### Upgrading

- Presets saved before 2.12.0 on an MV6, MV6 Gen 2, MV7 or MV7+ still switch 48V off when
  loaded on an MVX2U Gen 1 or Gen 2. If you load them there with a condenser mic, load each
  one on the mic it was made for and save it again, so it no longer holds 48V. Without that
  mic, delete the `phantom_power` line from the preset file instead.

## 2.11.1 — 2026-10-12

### Changed

- Playback Level is drawn in a lighter blue instead of orange, so a full bar no longer
  looks like a warning.
- Gain Lock and Config Lock show LOCKED in amber rather than error red, and Unlocked in
  plain white.
- The Summary shows "Muted: NO" in gray instead of green.
- Hints, the help overlay's close hint, the meter ruler and empty preset slots use a
  brighter gray that's easier to read. EQ band frequencies are white like other values.
- **MV7+:** the red and blue LED color sliders are lighter so their values are readable.

## 2.11.0 — 2026-10-12

A new look based on Shure's MOTIV Mix app, and more MVX2U Gen 2 controls.

### Added

- **MVX2U Gen 2:** Factory Reset on the Info tab, as in MOTIV Mix. It also clears the
  device name.
- **MVX2U Gen 2:** Monitor Mix is now two sliders, Mic Level and Playback Level, as in
  MOTIV. Both are read from the device and saved in presets.

### Changed

- Colors follow Shure's MOTIV Mix palette: lime for the focused control and active states,
  white for values, green for ON, red for Muted and errors. The focused control also gets a
  thick border, so focus doesn't rely on color alone.
- The selected tab is bold with a lime underline. Option rows such as Input Mode, Auto
  Level, Mic Preset and Tone Mode are segmented controls on every model, and Input Mode
  reads "Auto Level | Manual".
- The Info tab lists Device Actions before Capabilities, so Factory Reset stays on screen
  in short terminals.
- Dynamics and Reverb card descriptions wrap instead of being cut off. Hints read
  "[Enter] toggle" and "[Enter] cycle" everywhere.
- The physical mute button setting reads "Pressing it: Works / Ignored". The old "Mute
  Button: ON" looked like the mic was muted (MV6, MV6 Gen 2, MV7+).
- The Summary panel lists settings in the same order on every model.

### Fixed

- Loading a preset never writes a Playback Level of 0, which would silence playback.
- A preset from a model whose Monitor Mix is a mic/playback balance (MVX2U Gen 1, MV7) no
  longer sets Mic Level on other models, and the other way round. Before, a Gen 1 "all
  mic" preset could mute the mic on a Gen 2 or MV7+.
- A preset's Monitor Mix is written last, so if the device refuses it, the other settings
  still load.
- The "no device found" message lists the MV6 Gen 2.

## 2.10.0 — 2026-10-11

### Changed

- **MV6, MV6 Gen 2 and MV7+:** Monitor Mix is one block with Mic Level and Playback Level
  rows, as in MOTIV, instead of two separate blocks. Status messages, the Info tab and the
  readme use the same names. The MVX2U Gen 1, MVX2U Gen 2 and MV7 keep their single
  balance slider.

### Fixed

- A late reply from the device for Playback Level no longer lands in Monitor Mix and
  shifts every setting after it by one.
- Loading a preset onto a device with Gain Lock on unlocks it, writes the gain, and locks
  it again straight away, so a failed write can't leave the device unlocked.
- After a Factory Reset, shurectl waits for the device to finish restarting before
  reconnecting.
- **MV7:** trying to set the high-pass filter now says "HPF is not available on the MV7".

## 2.9.1 — 2026-10-10

### Fixed

- **Meter:** if the audio capture stalls, the meter drops to "---" instead of freezing on
  its last level. Short peaks and clips are no longer missed, and levels round to 0.1 dB
  rather than truncating, so -2.96 dB now reaches the red zone. The ruler's "0" label is
  drawn. Audio inputs in less common sample formats now work.
- **MVX2U Gen 2, MV6 and MV6 Gen 2:** loading a preset onto a device with Gain Lock on now
  applies the preset's gain. The device ignored the gain write before.
- **MV6, MV6 Gen 2 and MV7+:** loading a preset that has no Playback Level saved (one from
  another model or an older version) no longer silences headphone playback.
- After a Factory Reset, the status bar says the device is restarting and will reconnect on
  its own, instead of asking you to restart shurectl.

## 2.9.0 — 2026-10-09

### Added

- **MV6 Gen 2:** full support, with every setting MOTIV offers:
  - Gain, mute, Gain Lock, high-pass filter, Denoiser, Popper Stopper, mute button and
    Tone, as on the MV6
  - Auto Level settings: Target Level (Low / Med / High) and Adaptation Rate (Slow / Fast)
  - Denoiser strength from 1 to 100%
  - A Simple / Advanced Tone Mode on the EQ tab: Simple shows the Tone slider, Advanced a
    5-band EQ in 2 dB steps that `f` flattens
  - Mic Presets (Speech / Singing / Instrument) on the Main tab
  - Factory Reset on the Info tab
  - Everything is read from the device and saved in presets. Older presets load the
    defaults (Slow, 50%, Simple).
- `--demo mv6-gen2` to try the MV6 Gen 2 screens without the device.
- **MV6, MV6 Gen 2 and MV7+:** Mic Level and Playback Level as two separate sliders, as in
  MOTIV. The MV7+ used to show both as one mic/playback balance.

### Fixed

- EQ band changes now use the right encoding for each model.

## 2.8.1 — 2026-10-06

### Added

- Early MV6 Gen 2 support: it is recognised and works with the MV6's controls. Its new
  controls arrived in 2.9.0.

## 2.8.0 — 2026-10-05

### Added

- Rename your device: on the Info tab, press `Enter` on Device Name, type a name (1–31
  characters), and press `Enter` to save or `Esc` to cancel. The new name shows only once
  the device accepts it. Available on the MVX2U Gen 1, MVX2U Gen 2, MV6 and MV7+; the MV7
  has no device name.
- `shurectl --mute status` prints "on" or "off" without changing anything, for status-bar
  mic indicators.
- `shurectl --preset N` loads preset slot 1–4 onto the device without opening the TUI, for
  hotkeys and Stream Deck buttons.

## 2.7.0 — 2026-09-28

### Added

- Mouse support on every model:
  - Click a tab to switch to it. Locked tabs ignore clicks.
  - Click a control to select it, and click it again to toggle or cycle it.
  - Scroll over a slider or an EQ band to adjust it one step at a time. Fast trackpad
    scrolling no longer lags behind your gesture.
  - Preset Load, Save and Delete need a second click on the same button, so a stray click
    never deletes a preset.
  - Factory Reset still needs `Enter` to confirm; any click cancels it.
  - Only clicks and scrolling are captured. Most terminals let you hold `Shift` to select
    text.

### Changed

- `Esc` now cancels a preset rename and throws the new name away (it used to save it).
  `Enter` saves, and clicking outside the name field also cancels.

## 2.6.2 — 2026-09-27

### Added

- The header shows `[CONNECTED]` or `[DISCONNECTED]`. shurectl checks for the device every
  2 seconds and reconnects on its own after you unplug it and plug it back in.
- `r` refreshes, and reconnects straight away after a replug.

### Fixed

- Refresh reports an error when the device doesn't answer, instead of showing defaults
  with "State refreshed from device".
- A malformed reply from the device no longer crashes shurectl. If shurectl does crash, the
  terminal is restored instead of being left in a broken state.
- Unrecognised device replies are shown in the status bar instead of garbling the screen.
- Preset names can contain the letter `q`.
- `Shift+Tab` moves to the previous tab.
- `f` (Flatten EQ) does nothing on the MVX2U Gen 2 in Auto Level mode, where the EQ bands
  are hidden. It used to zero them.
- Gain Lock in a preset applies only on models that have it, so it no longer freezes gain
  on the MVX2U Gen 1, MV7 or MV7+.
- Out-of-range values in a hand-edited preset are clamped when it loads.
- EQ gains in a preset snap to the loading model's step size.
- After a refresh, reconnect or preset load, focus moves off controls that are now hidden
  or locked, so the arrow keys can't change them.
- **MV7+:** switching to Manual focuses Gain, as on every other model.

## 2.6.0 — 2026-09-27

### Added

- **MV7 (original):** support for mode, mute, gain (1.5 dB steps), monitor mix, Auto Level
  mic position and tone, Config Lock, EQ presets (Flat / High Pass / Presence Boost /
  both), compressor, and the Live Meter and Night Mode LEDs. EQ and Dynamics are locked in
  Auto Level, as on the MVX2U Gen 1.
- `--demo mv7` to try the MV7 screens without the device.

### Fixed

- Factory Reset is offered only on the MV7+. Before, pressing `Enter` twice on the Info tab
  could send the reset to other models with no button on screen.
- `f` (Flatten EQ) works only on models with EQ bands. It used to send EQ band changes to
  the MV6 and MV7+.
- A gain is rounded to the model's step size before it's sent, so a preset from a model
  with a higher maximum (60 dB on an MVX2U) loads as 36 dB on an MV6 and shows that.
- **MVX2U Gen 2:** settings no longer read back as defaults after loading a preset.
- **MVX2U Gen 2:** loading a preset is faster.

## 2.5.4 — 2026-09-06

No user-facing changes.

## 2.5.3 — 2026-09-03

### Changed

- **MV7+:** Reverb hints read "[Enter] to toggle" and "[Enter] to cycle", matching the
  Dynamics tab.

## 2.5.2 — 2026-08-28

Dependency updates. No user-facing changes.

## 2.5.1 — 2026-08-03

### Added

- Install with Homebrew: `brew install humblemonk/shurectl/shurectl`.

### Changed

- `cargo install` no longer puts the maintainer-only `probe` tool on your PATH.

## 2.5.0 — 2026-06-24

### Added

- The Info tab shows the device name, factory serial number and firmware version, when the
  device reports them.
- The header shows your device's name, or the model name if it has none, followed by its
  serial number.
- `--list` shows each device's factory serial number.

## 2.4.0 — 2026-06-22

### Added

- Windows support.
- `shurectl --mute` toggles mute without opening the TUI; `--mute on` and `--mute off` set
  it. Combine with `--device` to pick a device. Handy for hotkeys and Stream Deck buttons.

## 2.3.0 — 2026-05-09

### Added

- **MV7+:** support for gain, mode, mute, monitor mix and playback mix, high-pass filter,
  limiter, compressor, Denoiser, Popper Stopper, Tone, Factory Reset, plus:
  - A Reverb tab: on/off for the output and the monitor, type (Plate / Hall / Studio) and
    intensity
  - An LED tab: behavior (Live / Pulsing / Solid), brightness, themes and custom colors
  - LED settings are saved in presets

### Changed

- The Reverb and LED tabs appear only on the MV7+.

## 2.2.1 — 2026-05-01

### Added

- `--demo` takes a model name (`mvx2u`, `mvx2u-gen2`, `mv6`), and the status bar shows which
  model is being demoed.

## 2.2.0 — 2026-04-22

### Added

- **MVX2U Gen 2:** support for gain (0–60 dB), Gain Lock, monitor mix, 48V phantom power,
  a 5-band EQ in 0.5 dB steps, Tone (in Auto Level), Denoiser, Popper Stopper, high-pass
  filter, limiter and compressor. Unlike the Gen 1, its EQ and Dynamics tabs stay available
  in Auto Level.
- `f` on the EQ tab flattens the 5-band EQ (MVX2U Gen 1 and Gen 2).

### Changed

- EQ gains show one decimal place (for example, "+0.5 dB").

### Upgrading

- EQ gains in presets saved before 2.2.0 load at a tenth of their value (a saved -4 dB
  loads as -0.4 dB). Load each preset, set the EQ again, and save it.

## 2.1.0 — 2026-04-21

### Added

- **MV6:** a Monitor Mix slider on the Main tab, in both modes.

### Changed

- **MV6:** the mute button setting is read from the device instead of being stored by
  shurectl.

### Upgrading

- `~/.config/shurectl/mv6_state.toml` is no longer used and can be deleted.

## 2.0.0 — 2026-04-17

### Added

- **MV6:** support for gain (0–36 dB) and Auto Level, Tone from dark to bright, Denoiser,
  Popper Stopper, a setting to disable the physical mute button, and a high-pass filter
  (Off / 75 Hz / 150 Hz). shurectl detects which model is plugged in, and `--list` shows
  both.

### Changed

- Presets are saved safely: an interrupted save can no longer leave a half-written file.

## 1.3.1 — 2026-04-03

### Added

- macOS support.

## 1.3.0 — 2026-04-01

### Added

- `--device <PATH>` (`-D`) picks a specific device when more than one is plugged in. `--list`
  shows the paths.

## 1.2.0 — 2026-03-18

### Added

- `-l` as a short form of `--list`, and `-V` / `--version` to print the version.

### Changed

- **Linux:** the udev rule now grants access to whoever is logged in, with no group
  membership or logout needed. Reinstall the rule from the readme to switch to it.

## 1.1.0 — 2026-03-14

### Added

- A Presets tab with 4 named slots, saved as TOML files you can edit by hand. `s` saves the
  current settings into a slot, `Enter` loads it, and `d` / `Delete` removes it.

## 1.0.0 — 2026-03-14

First release, for the MVX2U Gen 1 on Linux:

- Gain (0–60 dB), Auto Level / Manual mode, and the Auto Level mic position, tone and gain
- Mute, 48V phantom power (with a ribbon-mic warning), Config Lock and monitor mix
- 5-band EQ with per-band on/off, limiter, compressor and high-pass filter
- A live level meter with peak hold, an Info tab, and `--demo` to try it without a device
