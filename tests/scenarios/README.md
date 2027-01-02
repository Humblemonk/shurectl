# End-to-end scenarios

Each `.jsonl` file here is one scenario. `cargo test --features qa --test e2e` runs it through
`shurectl --qa` on every model in its header, once with a fake device and once in demo mode
(where packet checks are skipped). The fake device starts in Manual at 24 dB; demo mode
starts where `shurectl --demo` does, in Auto Level at 36 dB. A scenario that depends on the
fake's settings or checks packets runs on the fake only. A **known bug** scenario states the
intended behaviour and must fail until the bug is fixed (see `"known_bug"` in
`tests/e2e.rs`). See `.claude/skills/qa/SKILL.md` for the line format and how to record one.

Keep this list in step with the files: add a row when you add a scenario.

## Not covered yet

Cases a QA sweep planned but no scenario checks. Remove a line when a scenario covers it.

- Navigation: EQ and Dynamics stay reachable in Auto on the MVX2U Gen 2, MV6s and MV7+;
  a click on a 🔒 tab does nothing; focus after switching Mode by click; `Q` quits
- Main: MV6 Gen 2 Auto rows (Target Level, Adaptation Rate); Mic Preset in Auto; the
  Summary block follows each change; a gain write while Config Lock is on
- EQ and Dynamics: a preset that switches the Gen 1 or MV7 to Auto re-locks EQ and Dynamics; MV6 Gen 2 Denoiser level (1–100%);
  Limiter and Compressor hidden on the Gen 2 in Auto
- LED (MV7+): every Behavior, and every Theme per Behavior; Custom RGB under Solid and Live
  (Edge, Middle, Interior)
- Mouse: click targets on the EQ, Reverb, LED, Presets and Info tabs and in Auto; a second
  click on a toggle fires it; preset Save and Delete arming by click
- Connection: recovery from an I/O failure with `r`; poll timing (no disconnect before the
  first poll); `r` in demo mode; the never-read screens after a first readback that fails
  (the harness's startup readback can't fail yet; unit tests in `main.rs` cover them)
- Presets: an empty slot; name length limit. (Which SETs each
  load sends, in what order, is `preset_loads_match_golden` in `main.rs`.)
- Info: device name length limit; Tab or `q` while Factory Reset is armed; the help overlay
  matches the readme key table

## Navigation and app shell

| Scenario | Models | Runs in | Checks that |
| --- | --- | --- | --- |
| `nav-tab-ring` | all | fake | Tab and Shift-Tab cycle the tabs and wrap at both ends without sending anything |
| `nav-tab-order-mv7plus` | MV7+ | fake, demo | The MV7+ shows all seven tabs in `Tab::ALL` order, Reverb and LED included |
| `nav-tab-order-hides-reverb-and-led` | MVX2U, MVX2U Gen 2, MV6, MV6 Gen 2 | fake | Models without the hardware hide Reverb and LED rather than reordering tabs |
| `nav-focus-ring` | all | fake | Main starts on Mode; ↑/↓ walk Mode → Mute → Gain; `j`/`k` move like ↓/↑ |
| `help-overlay` | all | fake, demo | `?` opens and closes help, Esc closes it, and keys and clicks behind it do nothing |
| `mouse-click-targets` | all | fake, demo | Every control's click region focuses that control and sends nothing, at sizes from 80x24 (the minimum) to 120x50 |
| `terminal-too-small` | all | fake, demo | Below 80x24 only the size notice draws: keys, clicks and the wheel change no setting, `q` and Ctrl+Q don't quit while a name is being edited (only Ctrl+C does), and `q` quits otherwise |
| `terminal-too-small-cut-short` | all | fake | Below 80x24 after a failed reconnect cut a name edit short, `q`/`Q` don't quit and `Esc` leaves keys held back until the terminal fits again and `Esc` clears it |
| `terminal-too-small-cancels-prompts` | MV7+, MV6 Gen 2, MVX2U Gen 2 | fake | Below 80x24 any key, Enter included, cancels an armed Factory Reset or preset load and sends nothing; the status says so once the terminal fits |
| `mouse-wheel-adjusts-gain` | all but MV7 | fake | The wheel over Gain steps it ±1 dB; the wheel over Mode only focuses it |
| `mouse-click-selects-option` | all | fake | A click on the active pill of the focused Input Mode strip, or on its label, sends nothing; a click on the other pill switches to it |
| `quit` | all | fake, demo | `q` quits without sending anything |
| `ctrl-letters-do-nothing` | all | fake, demo | A letter pressed with Ctrl isn't the plain key: Ctrl+D deletes no preset, Ctrl+S saves none |
| `quit-ctrl-c` | all | fake, demo | Ctrl-C quits |
| `demo-starts-like-shurectl-demo` | all | demo | Demo mode starts where `--demo` does (Auto Level, 36 dB, "Demo mode" status, no serial), switches to Manual and steps gain down from 36 dB |
| `mouse-click-targets-dynamics` | all | fake | The same click-target check on the Dynamics tab, at 120x40 and 80x24 |
| `meter-peak-hold-expires` | all | fake | The level bar follows the newest peak for 0.3 s, the `pk` readout holds the loudest for 3 s on the harness's fake clock, and full scale formats as `0.0 dBFS` / `pk 0.0` without a `+` sign |
| `meter-clears-on-disconnect` | all | fake | Unplugging clears the level bar and `pk` readout immediately on a failed write or poll, without waiting for the rolling windows to expire, and reconnecting doesn't bring the old reading back |
| `harness-demo-skips-no-packets` | all | fake, demo | Harness: `no_packets` is a packet check, skipped in demo mode rather than failed |
| `harness-mv7-demo-has-no-device-name` | MV7 | fake, demo | Harness: the MV7 Info tab shows no device name, as the MV7 has none |

## Main tab

| Scenario | Models | Runs in | Checks that |
| --- | --- | --- | --- |
| `mute-toggle` | all but MV7 | fake, demo | Enter and Space toggle Mute, send MUTE, and show `● ON` in the error colour |
| `mute-follows-the-device` | all | fake | Mute changed on the device itself (its mute button) shows within a second with a status saying so; a mute from shurectl stays as it is |
| `mute-elsewhere-keeps-step` | all | fake | A gain step right after the mic's mute button was pressed still goes out, and the mute shows |
| `step-reads-device-first` | all | fake | A gain step after a recent write polls the device first: if gain changed elsewhere, it shows the device's gain instead of stepping from the stale one, and the next press steps from it |
| `auto-level-step-keeps-moving-gain` | MVX2U, MV7 | fake | In Auto Level mode, a Monitor Mix step still goes out when the pre-step poll sees a changed gain |
| `auto-level-mic-level-step-keeps-moving-gain` | MVX2U Gen 2, MV6, MV6 Gen 2, MV7+ | fake | In Auto Level mode, a Mic Level step still goes out when the pre-step poll sees a changed gain, keeping the new gain |
| `gain-above-max-is-unusable` | all but MV7 | fake | A gain reply above the model's maximum is ignored by the live poll, stops a gain step before writing, and fails `r` instead of showing or stepping from it |
| `settings-follow-the-device` | all | fake | Gain, Monitor Mix and mode changed elsewhere (a script, MOTIV) show within a second, several at once in one status |
| `mode-elsewhere-keeps-focus` | all | fake | A mode changed elsewhere keeps focus on a control both modes show, so Enter on Mute still mutes; Gain, gone in Auto, moves focus to Mode |
| `mode-switch-failed-keeps-mode-focus` | all | fake | A failed Mode switch (I/O error) keeps focus on Mode and the prior mode on screen, so Enter switches to Auto Level after reconnecting |
| `mode-twice-keeps-mute` | MVX2U Gen 2, MV6, MV7+ | fake | On models with no Auto Level rows, switching to Auto keeps focus on Mode so a second Enter switches back to Manual (focusing Gain) instead of unmuting the mic |
| `manual-after-auto-re-reads-gain` | MVX2U, MV6 | fake | A TUI switch from Auto to Manual re-reads the gain and names a change in the status, so → steps from the device's Manual gain, not one read in Auto (unconfirmed on these two models); unanswered, the status still names the switch, adds that the settings are unread, and → sends nothing |
| `playback-level-follows-the-device` | MVX2U Gen 2, MV6 Gen 2, MV7+ | fake | A Playback Level changed elsewhere shows within a second (not polled on the MV6, whose GET is unconfirmed, #99) |
| `mute-poll-finds-the-device-gone` | all | fake | Unplugged at 0.5 s, the device shows as disconnected by the mute poll at 1 s, before the 2 s presence poll |
| `gain-adjust` | all but MV7 | fake | ←/→ step gain by 1 dB and send GAIN |
| `gain-limits-60db` | MVX2U, MVX2U Gen 2 | fake | Gain clamps at 0 and 60 dB, and sends nothing past either end |
| `gain-limits-36db` | MV6, MV6 Gen 2, MV7, MV7+ | fake | Gain clamps at 0 and 36 dB, sends nothing past either end while connected, and still explains why a press at a limit is refused while unread or disconnected |
| `gain-lock-blocks-gain` | MV6, MV6 Gen 2, MVX2U Gen 2 | fake | Gain Lock sends GAIN_LOCK and shows LOCKED; ←/→ on Gain then send nothing and report why in the status bar |
| `monitor-mix-adjust` | all | fake, demo | Monitor Mix (Mic Level on some models) moves 1% per press, clamps at 0 and 100%, and sends nothing past either end |
| `monitor-mix-packets` | MVX2U | fake, demo | The Gen 1 slider sends MONITOR_MIX |
| `monitor-mic-playback-levels` | MVX2U Gen 2, MV6, MV6 Gen 2, MV7+ | fake, demo | Mic Level and Playback Level are separate controls that send MIC_LEVEL and PLAYBACK_LEVEL |
| `mv7-monitor-mix-block` | MV7 | fake, demo | Monitor Mix at 10%, 50% and 100% sends the `setBlock 22` words from the usbmon captures |
| `mv7-monitor-mix-floor` | MV7 | fake | → from 0% steps to 1%, 2% and 3% without an error, though the mic stores 1% and 2% as 0% and answers `[Failed]` to them |
| `phantom-power` | MVX2U, MVX2U Gen 2 | fake, demo | Enter and Space toggle 48V and send PHANTOM; ←/→ do nothing |
| `config-lock` | MVX2U, MV7 | fake, demo | Enter toggles Config Lock and the block shows LOCKED or Unlocked |
| `config-lock-packets` | MVX2U | fake, demo | Config Lock sends LOCK |
| `mv6-gen2-mic-preset` | MV6 Gen 2 | fake | Enter cycles Mic Preset through Speech, Singing and Instrument; the live poll and `r` then read the preset's mode, Denoiser and Popper Stopper back (#232); ←/→ do nothing |
| `mv6-gen2-mic-preset-click` | MV6 Gen 2 | fake, demo | A click on a Mic Preset pill selects that preset in one write, two pills away included; a click on the active one sends nothing |
| `mode-auto-locks-eq` | MVX2U | fake | Switching to Auto sends MODE and shows EQ and Dynamics as locked (🔒) with the tab bar intact (the harness reads the drawn frame, not the backend's copy, which kept a stale cell after each 🔒), and Tab skips them |
| `gain-check` | all | fake | `g` replaces the Summary with the Gain check card and sends nothing; peaks during the 500 ms settle period are ignored; after 10 s it shows the loudest peak and a gain to try, follows a gain set elsewhere, says "Heard nothing." without input, restarts on a gain change, `g` or Esc cancels, and leaving Manual stops it |
| `gain-check-from-the-meter` | MVX2U, MV7, MV7+ | fake | The Level meter comes right after Gain in the focus ring; Enter on it starts and cancels the gain check |
| `gain-check-from-the-meter-gain-lock` | MVX2U Gen 2, MV6, MV6 Gen 2 | fake | The same, with Gain Lock between Gain and the Level meter |
| `gain-check-survives-a-refused-wheel-step` | all but MV7 | fake | A wheel step on Gain refused because another level changed on the device leaves a running gain check's time and loudest peak alone; one that lands starts it over |
| `gain-check-stops` | all | fake | The gain check refuses to start while muted, and stops when the mic is muted or unplugged |
| `gain-check-stop-keeps-the-status` | all | fake | Loading an Auto Level preset while the gain check listens says both that the preset loaded and that the check stopped |
| `gain-check-demo` | all | demo | `g` in demo mode is refused: there is no level meter |

## Auto Level

| Scenario | Models | Runs in | Checks that |
| --- | --- | --- | --- |
| `auto-level-position-tone` | MVX2U, MV7 | fake | Auto shows Auto Level Controls; Mic Position cycles Near/Far and Tone cycles Natural → Bright → Dark → Natural |
| `auto-level-packets-mvx2u` | MVX2U | fake | Those controls send AUTO_POSITION and AUTO_TONE, and Auto Gain cycles and sends AUTO_GAIN |
| `mv7-auto-level-dsp-mode` | MV7 | fake | Mode, Mic Position and Tone each send one `dspMode` number |
| `mv7-auto-level-survives-manual` | MV7 | fake | Mic Position and Tone, which the MV7 reports only in Auto Level, are unknown after a start in Manual, and sent again when Mode goes to Manual and back, also after `r`, and unknown again after a replug |
| `mv7-refused-load-keeps-auto-level` | MV7 | fake | An Auto Level preset the MV7 refuses, or fails to load, leaves the Mic Position from before for the next switch to Auto Level |
| `mv7-demo-preset-keeps-auto-level` | MV7 | demo | Loading a Manual preset from Auto Level leaves Mic Position and Tone known, so a preset saved then holds them |

## EQ

| Scenario | Models | Runs in | Checks that |
| --- | --- | --- | --- |
| `eq-gen1-enable-bands` | MVX2U | fake | The EQ switch highlights and shows its toggle hint when focused, sends EQ (Enabled/Bypass), and each band's On switch sends its EQ_BAND_n_ENABLE |
| `eq-band-step-clamp` | MVX2U, MV6 Gen 2 | fake | ←/→ on the band selector send nothing; band gain steps 2 dB, clamps at +6/−8 dB; `f` flattens all five bands |
| `eq-band-step-gen2` | MVX2U Gen 2 | fake | The same on the Gen 2, which steps 0.5 dB |
| `eq-tone-steps` | MVX2U Gen 2, MV6, MV6 Gen 2, MV7+ | fake | Tone steps 10% between 100% Dark and 100% Bright and sends TONE; `f` doesn't touch it |
| `mv6-gen2-tone-mode` | MV6 Gen 2 | fake, demo | Tone Mode switches between Simple (Tone slider) and Advanced (5-band EQ) and sends TONE_MODE |
| `mv7-lock-eq-compressor` | MV7 | fake | Config Lock sends `lock on`/`off`; the EQ preset cycles four values (`setBlock 31`) and fits at 80x24; the Compressor cycles four values (`setBlock 19`) |

## Dynamics, Reverb and LED

| Scenario | Models | Runs in | Checks that |
| --- | --- | --- | --- |
| `dynamics-limiter-compressor` | MVX2U, MVX2U Gen 2, MV7+ | fake | Limiter toggles and sends LIMITER; Compressor cycles Off → Light → Medium → Heavy → Off |
| `dynamics-card-click` | MVX2U, MVX2U Gen 2, MV7, MV7+ | fake | A click on a Compressor option selects it in one write, three steps away included; a click on the active one sends nothing |
| `mv7-limiter` | MV7 | fake | The Limiter toggles and sends `setBlock 1F` (block from Shure's DSP settings file, unconfirmed on hardware); focus moves Limiter ↔ Compressor |
| `mv7-unread-limiter-note-is-a-sentence` | MV7 | fake | After a mode switch whose re-read misses the Limiter, the status says both as two sentences |
| `mv7-unanswered-limiter` | MV7 | fake | An unanswered `getBlock 1F` leaves other settings usable, shows Unknown at 120x40 and 80x24, refuses Limiter writes, says a preset load left Limiter out without changing it on the mic, and recovers when the line answers again |
| `dynamics-denoiser-popper` | MVX2U Gen 2, MV6, MV6 Gen 2, MV7+ | fake, demo | Clicking focuses without sending; Denoiser and Popper Stopper toggle and send |
| `dynamics-hpf-cycle` | all but MV7 | fake | HPF cycles Off → 75 Hz → 150 Hz → Off and sends HPF |
| `mute-button-setting` | MV6, MV6 Gen 2, MV7+ | fake, demo | Mute Button toggles between Works and Ignored and sends MUTE_BUTTON |
| `mv7plus-refused-mute-button` | MV7+ | fake | A Mute Button GET answered with an unknown address leaves other settings usable, shows Unknown at 120x40 and 80x24, refuses button writes, says a preset load left it out, and recovers when the GET answers again |
| `mv7plus-mute-button-firmware` | MV7+ | fake | An unread Mute Button on firmware 1.3.0.13 shows the 1.4.0 requirement in the Summary and on its card, without a read-error notice, at 120x40 and 80x24; newer and unknown firmware keep the notice, unread controls send nothing, and a successful GET stays authoritative |
| `reverb-controls` | MV7+ | fake, demo | Reverb output, monitoring, type and intensity (clamped 0–100%) each send their feature |
| `led-brightness` | MV7+ | fake, demo | Enter cycles LED brightness and sends LED_BRIGHTNESS |
| `led-custom-rgb` | MV7+ | fake, demo | Pulsing with a Custom theme reveals R/G/B sliders that send LED_PULSING_COLOR; choosing Shure hides them |
| `led-pulsing-theme-unknown-until-chosen` | MV7+ | fake, demo | The pulsing theme, which the MV7+ can't report, shows Unknown until Enter picks one |
| `led-refresh-settles-focus` | MV7+ | fake | `r` keeps a Pulsing Custom theme and focus on its RGB slider; a replug makes the theme unknown and moves focus off the hidden slider, so `→` sends nothing and `↓` steps over visible controls |
| `led-mv7-live-meter-night-mode` | MV7 | fake, demo | Live Meter and Night Mode render as boolean toggles (`● ON` / `○ OFF`, `[Enter] toggle`) and send `meterMode` and `dimMode` |

## Presets

| Scenario | Models | Runs in | Checks that |
| --- | --- | --- | --- |
| `preset-save-load-delete` | all | fake, demo | `s` saves the current settings, Enter and Enter in the load box load them back but leave mute alone (`r` reads it back), `d` deletes without sending |
| `preset-auto-summary` | all | fake, demo | Saving in Auto Level shows `Auto` without the unused Manual gain on every model's preset card, and saving in Manual shows the gain without `Auto` |
| `preset-load-confirm` | all | fake | Enter on Load opens the load box listing what would change (a gain set on the device) and sends nothing; Esc, another key, Cancel and a click on a slot's Load button behind it each cancel; a click on the box's text does nothing; the box's Load button loads; a matching preset says so |
| `preset-load-confirm-phantom` | MVX2U, MVX2U Gen 2 | fake, demo | A preset that switches 48V on shows it in the caution colour, and cancelling sends nothing |
| `preset-name-edit` | all | fake, demo | Renaming takes typed text including `q`; Ctrl-C doesn't quit while editing; Esc or clicking away cancels |
| `altgr-types-in-names` | all | fake, demo | A character typed with AltGr, which Windows reports as Ctrl+Alt, goes into a name; one with Ctrl alone doesn't |
| `preset-load-unlocks-relocks` | MV6, MV6 Gen 2, MVX2U Gen 2 | fake | Loading under Gain Lock sends unlock → GAIN → re-lock, in that order, and the gain applies |
| `preset-old-file-keeps-fields` | MVX2U Gen 2, MV6, MV6 Gen 2, MV7+ | fake, demo | A pre-Playback-Level preset file (`fixtures/presets-v2.9`) loads without zeroing Playback Level |
| `mv7-text-shell` | MV7 | fake | Gain, mute, a preset load that has to restore a changed gain, and Mode all go over the MV7 text shell |
| `preset-from-mvx2u-gen2-keeps-mv6-gen2-settings` | MV6 Gen 2 | fake | An MVX2U Gen 2 preset keeps the MV6 Gen 2's Mute Button and Denoiser level, which the Gen 2 doesn't have |
| `preset-from-mv6-gen2-keeps-mvx2u-gen2-settings` | MVX2U Gen 2 | fake | An MV6 Gen 2 preset keeps the MVX2U Gen 2's Limiter and Compressor |
| `preset-load-cut-short` | MVX2U Gen 2, MV6, MV6 Gen 2 | fake | A preset load that loses the device says it may be only partly loaded; after the reconnect it says so again, and that Gain Lock is off, only if the load changed something |
| `preset-retry-cut-short` | MVX2U Gen 2, MV6, MV6 Gen 2 | fake | When loading a partly loaded preset again fails too, the status still says it is partly loaded and that Gain Lock is off; once a load finishes, a later one that sends nothing doesn't say so |
| `factory-reset-forgets-a-partly-loaded-preset` | MVX2U Gen 2, MV6 Gen 2, MV7+ | fake | After a Factory Reset, a preset load that sends nothing isn't called partly loaded because of one cut short before the reset |
| `preset-without-gain-lock-cut-short` | MVX2U Gen 2, MV6, MV6 Gen 2 | fake | A preset that didn't save Gain Lock, cut short after the unlock, says to turn Gain Lock on after loading it again, also when the retry fails |
| `preset-retry-loses-a-new-gain-lock` | MVX2U Gen 2, MV6, MV6 Gen 2 | fake | Gain Lock switched on between two loads that are cut short, the second after the unlock: the status says to turn it on again, and after a third too |
| `preset-load-unread-playback-level` | MV6 | fake | With the Playback Level unread, the load box names it as one that may be skipped; reading it later doesn't make a load that sent nothing a partly loaded one |
| `preset-load-that-sent-nothing` | all but MV7 | fake | After a preset with settings this model lacks, a load that loses the device before its first write isn't called partly loaded after the reconnect |
| `preset-load-unread-setting` | MV7+ | fake | With the Mute Button unread, the load box names it as one that may be skipped; reading it again later doesn't count as a partly loaded preset |
| `held-enter-confirms-nothing` | MVX2U Gen 2, MV6 Gen 2, MV7+ | fake | A held Enter opens the Factory Reset prompt or the load box but doesn't confirm it; an Enter of its own does |
| `mv7-preset-load-cut-short` | MV7 | fake | A preset load whose Compressor write goes unanswered says it may be only partly loaded, and loads when tried again |
| `mv7-mute-read-says-partly-loaded` | MV7 | fake | A preset load that failed partway is still named when the first read that works after it is the one a failed mute does |
| `preset-retry-after-one-that-unlocks` | MVX2U Gen 2, MV6, MV6 Gen 2 | fake | A load cut short after one that was to turn Gain Lock off: the status doesn't say to turn it on |
| `mv7-auto-preset-leaves-limiter-out` | MV7 | fake | With the Limiter unread, loading an Auto Level preset doesn't mention it: Auto Level has no Limiter to load |
| `mv7-limiter-read-late-still-loads` | MV7 | fake | With the Limiter unread, the load box says it may be skipped; when the load's own read gets it, the Limiter loads and the status doesn't say it didn't |
| `preset-without-gain-lock-keeps-it` | MV6, MV6 Gen 2, MVX2U Gen 2 | fake | An MV7+ preset (no Gain Lock) unlocks to write the gain, then locks again |
| `preset-unreadable-file-is-kept` | all | fake, demo | An unreadable preset file isn't saved over; `s` tells you to press `↓` then `d` from the name row (where `d` does nothing) or `d` from the actions row, `d` deletes it, and `s` then saves |

## Info tab and device lifecycle

| Scenario | Models | Runs in | Checks that |
| --- | --- | --- | --- |
| `info-tab-readback` | all | fake | The Info tab shows the serial number and firmware read from the device |
| `mv7-info-tab-inert` | MV7 | fake | The MV7 Info tab has no interactive controls: arrow keys, Enter and Space do nothing while connected, while settings are unread, and while disconnected |
| `firmware-update-notice` | MVX2U Gen 2, MV6, MV6 Gen 2, MV7+ | fake | Once the archive lists newer firmware, the header shows the update badge; a click on it, `u`, or Enter on the Info tab's Firmware row opens the notice, which `u`, Esc or a click closes, sending nothing; unplugged, the badge and notice go, and the badge comes back on reconnect; with the update installed the badge goes and the row is no longer a focus stop; long 4-part versions drop the unfocused `"in the MOTIV mobile app"` suffix whole at 80x24 and show it again once it fits |
| `firmware-update-not-compared` | MVX2U Gen 1, MV7 | fake | Models the archive isn't checked for show no badge, no update on the Info tab, and `u` does nothing |
| `firmware-update-demo` | all | demo | Demo mode has no firmware version, so no badge shows, `u` does nothing, and help leaves `u` out |
| `rename-device` | all but MV7 | fake, demo | Empty and whitespace-only device names are refused; a valid one sends DEVICE_NAME, without its non-ASCII characters |
| `unread-settings-keep-a-typed-device-name` | all but MV7 | fake | Enter on a device name while the settings are unread keeps the editor open with what was typed, and says to press Esc, then `r` |
| `factory-reset-needs-two-enters` | MV7+, MV6 Gen 2, MVX2U Gen 2 | fake, demo | The first Enter only arms Factory Reset; moving focus or clicking cancels it; a second Enter sends it |
| `factory-reset-cancelled-by-device-change` | MV7+, MV6 Gen 2, MVX2U Gen 2 | fake | A setting changed on the device while Factory Reset is armed (mute, then mode) disarms it, and the status names the change and says the reset was cancelled; the next Enter only arms it again (#230) |
| `factory-reset-reconnects` | MV7+, MV6 Gen 2, MVX2U Gen 2 | fake | After a reset the device drops off, reconnects, and reads back factory state |
| `factory-reset-leaves-settings-unread` | MV7+, MV6 Gen 2, MVX2U Gen 2 | fake | Between a reset and the reconnect, a muted mic shows Mute OFF, `s` and a preset load are refused with "press r to retry", and the reconnect doesn't call the preset partly loaded |
| `factory-reset-demo-keeps-controls` | MV7+, MV6 Gen 2, MVX2U Gen 2 | demo | After a Factory Reset in demo mode the controls still work |
| `unplug-replug` | all | fake | An unplug shows DISCONNECTED; replugging reconnects on the second poll or straight away on `r` |
| `disconnected-refuses-writes-but-mute` | all | fake | While the device shows as disconnected, a gain step is refused with "Nothing sent", sending nothing and keeping the gain shown; Mute is still tried; `s` still saves; a preset load is refused before its box opens; an already-open preset load box closes on disconnect and stays closed after automatic reconnect; after the reconnect a step goes through |
| `disconnected-refuses-rename` | all but MV7 | fake | While disconnected, Enter on Device Name is refused before the editor opens; a rename already open keeps its text on Enter, and saves once the device reconnects |
| `disconnected-refuses-factory-reset` | MV7+, MV6 Gen 2, MVX2U Gen 2 | fake | While disconnected, Enter on Factory Reset is refused before it asks to confirm; an already-armed Factory Reset disarms on disconnect and requires fresh confirmation after automatic reconnect |
| `unplugged-after-failed-reopen-says-so` | all | fake | An `r` that loses the device and can't open it again says why; pressed again while another shurectl holds the lock, it still says it can't open the device, not that another shurectl has it; an unplug straight after says it was unplugged at the next poll |
| `unseen-replug-shows-mute-off` | all | fake | A muted mic unplugged and plugged back in between presence polls, found by the live poll, shows Mute OFF until it reconnects, with a hint that doesn't say "plugged back in", and `s` still saves the settings read before; the reconnect then reads Muted again |
| `mute-while-lost-then-unplugged-shows-off` | all | fake | A Mute that lands while the device only shows as disconnected goes back to OFF once it is unplugged |
| `replug-unopenable-shows-mute-off` | all | fake | A muted mic plugged back in that can't be opened shows "Settings not read" with Mute OFF, never Muted over a live mic, and the status says why while shurectl retries; unplugged then, it says so; it reconnects once it can be opened |
| `busy-device-sends-nothing` | all | fake | While another shurectl holds the device lock, Gain and Mute writes send nothing and keep Mute OFF, the live poll skips its turn, and once released the poll catches up and `r` refreshes |
| `busy-write-shows-mute-off` | all | fake | A gain step on a muted mic that fails because another shurectl holds the device lock shows Mute OFF, and once released the poll says what it read, also when the mic was unmuted meanwhile |
| `refresh-while-busy-shows-mute-off` | all | fake | An `r` while another shurectl holds the device lock shows Mute OFF and keeps the other settings, unread: once released the poll says what it read, also when the mic was unmuted meanwhile, and a gain step waits for an `r` that works |
| `replug-while-busy-waits` | all | fake | Replugging while another shurectl holds the lock shows the waiting screen with no controls (Mute hidden, Enter and `r` send nothing), then loads state on the live poll once the lock is released |
| `reconnect-failed-read-shows-mute-only` | all | fake | After a replug whose readback fails, the Main tab shows "Settings not read" with only Mute (shown OFF, not the pre-unplug Muted state or gain) until `r` reads the device |
| `readback-order` | MVX2U Gen 2, MV7+ | fake | A dropped ack doesn't shift the replies of a later `r` |
| `refused-command-stays-connected` | all | fake | A refused GET fails `r`'s readback without marking the device disconnected; the reconnect reads it again |
| `write-failed-keeps-screen` | all | fake | When a write fails (I/O error), Mute and Gain keep showing what the device has |
| `mv7-rejected-write-keeps-screen` | MV7 | fake | A Mode, Mute or Gain change the MV7 rejects is undone on screen, and the mic stays connected |
| `readback-failed-reconnect-refuses-writes` | all | fake | If a reconnect can't read the device, writes other than mute are refused and the screen kept until `r` succeeds; mute still goes through and follows the mic, and the status keeps saying the settings aren't read |
| `mv7-unconfirmed-mute-shows-off` | MV7 | fake | A mute the MV7 neither confirms nor lets be read back shows as OFF with the state called unknown, never as Muted over a live mic |
| `mv7-unconfirmed-unmute-is-read-back` | MV7 | fake | After an unmute the MV7 neither confirms nor lets be read back, the poll's first read says "Mute read: OFF", so the status no longer calls the mute unknown |
| `mv7-rejected-mute-unread-keeps-hint` | MV7 | fake | A mute the MV7 rejects while the settings are unread says to press `r` as well as why |
| `readback-unanswered-get-keeps-state` | all | fake | An `r` whose first GETs get no usable reply opens the device again and reads the same mute and gain; one that never works is `refresh-failed-read-keeps-settings` |
| `refresh-failed-read-keeps-settings` | all | fake | An `r` whose reads or reopen fail on a device still connected keeps the settings, tab and focus, shows Mute OFF, says to press `r`, and refuses steps until a read works; the next mute read says "Mute read: ON", not "changed on the device"; an `r` that loses the device and can't open it again shows the "Settings not read" screen, and says why it can't open it while it retries |
| `never-read-names-the-firmware` | MV6 Gen 2 | fake | A reconnect whose readback fails shows the "Settings not read" screen with the firmware version it read and the advice to update it in the MOTIV app, also at 80x24; a later `r` that fails after a read worked names neither, and nor does a reconnect the device answers nothing to |
| `editing-name-unread-hint-says-esc` | all but MV7 | fake | While a preset name is being edited, a mode change whose re-read fails and a mute change after it both say "press Esc, then r", since `r` would be typed into the name; after Esc, `r` refreshes |
| `reconnect-cut-short-mute-read-says-esc` | all | fake | After a replug whose readback fails cuts a preset rename short, the first mute read says "Mute read: ON" with "press Esc, then r", `r` stays ignored until Esc, and then refreshes |
| `disconnect-holds-keys-for-a-closed-prompt` | all | fake | After an unplug closes the preset load box, a replug whose readback fails holds keys back, so the Enter meant for the box sends nothing instead of toggling Mute; a key pressed while unplugged works (`?` opens help) and spends the hold |
| `readback-extra-ack-keeps-eq-band-5` | MVX2U Gen 2 | fake | After one ack too many, `r` reads EQ band 5's gain the first time: the readback drains queued input first |
| `readback-extra-ack-keeps-serial` | MV6, MV7+ | fake | After one ack too many, `r` still reads the serial number: the readback drains queued input first |
| `mute-poll-clears-extra-ack` | MV6, MV7+ | fake | After one ack too many, the next mute poll discards it, so a later `r` reads the serial number |

