---
paths:
  - "src/ui.rs"
  - "src/app.rs"
---

# UI look

shurectl follows Shure's MOTIV Mix desktop app in dark mode. Color values were measured from
the lossless screenshots in the MOTIV Mix user guide: shure.com/en-US/docs/guide/MOTIV-Mix
loads its HTML from `pubs2-api.prod.shureweb.eu/documents/public/render/10716.html.twig`.
Review-site JPEGs and old MOTIV builds have misled us (gray faders, blue accents); check new
colors against the guide.

**Palette.** Use the `C_*` constants at the top of `ui.rs`, never a new `Color::Rgb`. The
only literal RGBs are the MV7+ LED R/G/B channel sliders, which show the channel itself,
lightened so their bar text stays readable.

- **Lime `C_ACCENT`** marks where you are and what is active: the focused control (with a
  `BorderType::Thick` border from `focus_border()`, so focus never relies on color alone), the
  selected tab's underline, the active pill in `segmented_span()`, name editing, EQ gains,
  and the Gain and Denoiser level bars (MOTIV's fader fill). Keep it off large areas and off
  plain values: full lime frames and lime values read as too bright.
- **Values and headings** are `C_TEXT` white, labels and hints `C_DIM`, frames `C_BORDER`.
  `C_DISABLED` (3:1, below the 4.5:1 text minimum) is only for inactive things: locked tabs
  (navigation skips them), the locked gain bar, empty bar segments. Anything people read,
  including "auto" in the Summary and the meter's "no device", is `C_DIM` or brighter.
- **Bars:** Mic Level / Monitor Mix, Tone and Reverb Intensity use `C_BLUE`; Playback Level
  `C_PLAYBACK_LEVEL` prismblue, so the two adjacent monitor gauges stay distinct.
  A gauge draws its label in the bar color over the empty part and in `C_SURFACE` over the
  fill, so every bar color needs 4.5:1 against `C_SURFACE` (pure red or blue falls short).
- **States:** ON and the meter's safe zone `C_SUCCESS` (MOTIV's meter green, bluer than the
  lime), alerts `C_ERROR` (Muted ON is red, not green), warnings `C_WARN`. A locked Gain Lock
  or Config Lock block shows LOCKED, its title and its frame in `C_WARN` (a chosen state, not
  an error); Unlocked is `C_TEXT`. Red is for errors, Muted, clipping and destructive actions,
  amber for cautions; never use either as decoration.
- **Preset load box:** labels and old values `C_DIM`, each new value in its Summary row's
  colour (`summary_value()`), `C_TEXT` for values the Summary lacks, and 48V switching on in
  `C_WARN` as a caution where the Summary shows `C_SUCCESS`.

**Controls.** Option strips (Input Mode, Auto Level rows, Mic Preset, Tone Mode) go through
`segmented_span()`: gray segments with a black-on-lime active pill, pushed with no gap between
them. The selected tab is bold white over a lime underline, not a pill.

**Wording.** Hints read `[Enter] toggle` and `[Enter] cycle`. Never put "Mute" next to
ON/OFF/Enabled for anything but the mute state itself: the mute-button setting reads
"Pressing it: Works / Ignored" (`mute_btn_span()`). Card descriptions are one sentence that
wraps; don't break lines by hand.

**Never read.** When the first readback on a connection fails (at startup, a reconnect
after a replug, or an `r` that found the device gone; `App::settings_never_read`), the
content area shows a notice instead of the settings (`draw_never_read()`), and when the
device answered, just not usably (`App::never_read_answered`), the advice to update its
firmware and the version read (`App::never_read_firmware`), since shurectl supports only
the latest firmware and the Info tab is locked; the other tabs lock, and no default or
pre-unplug value is drawn as the mic's; Mute shows OFF until the live poll reads it.
If nothing could be sent (`App::shows_no_controls()`), no control shows at all, Mute
included, since a mute press that fails leaves the mic live: another shurectl
holds the device (`App::waiting_for_device`; the live poll reads everything once it is free,
and `r` tries for a second), or the device isn't connected (one plugged back in that can't be
opened, or an `r` that lost it; the presence poll keeps trying). Any new path onto this screen
goes through that check, never a check of its own (maintainer decision 2026-11-29). Otherwise
the Mute control shows, focused, since mute needs no readback. A readback that works clears both.
Values put back or left unread after a failed write mid-session were read once, and still show;
so do they after an `r` that failed on a device that stayed connected, with Mute shown OFF
(`keep_read_settings_unread()`).
Factory Reset and a device rename wait for a full read too (`reads_no_state()`), so a mic whose
readback always fails can't be reset from shurectl. That's deliberate (maintainer decision
2026-11-21): a destructive write shouldn't go to a device that can't be read. Don't flag it.

**Size.** Every screen of every model fits 80x24 (`MIN_SIZE`, btop's minimum); below it `draw()`
shows only btop's "Terminal size too small" notice. Check a new block at 120x40 (the golden size)
and 80x24, where Main has 21 content rows and its left column 44 inner columns; the MVX2U Gen 1
Auto Main already uses all 21. Every control, value, warning and click target must show at 80x24.
Only these may be left out: focus hints, which go through `with_hint()` so they drop whole; the
status bar's full hint (it falls back to `[?] Help  [q] Quit`); the Info tab's Capabilities
list; the Info tab Firmware row's `"in the MOTIV mobile app"` suffix when long version numbers
don't leave room for it (the notice opened from the row or `u` still says so); the header's S/N
while the firmware update badge shows (the Info tab shows it, and it gives way first, so the
badge never does); and text whose length the user sets, a saved preset's summary line and a
long device name in the header. `every_screen_fits_the_min_size` checks the demo states with empty presets, and
compares word counts so a word cut in one place still fails even if it shows elsewhere. Dynamics
cards go through `draw_card_grid()`, which wraps them onto more rows rather than clip a title.

**Shared across all models** unless the hardware makes it impossible (the rule, its intended
differences and Hiding vs. locking are under Cross-Device UI Consistency in `AGENTS.md`):

- **Tab set and order**: `Tab::ALL` is the source of truth. Models filter it, never reorder it
- **Keybindings**: Tab/Shift-Tab cycles tabs, ↑/↓ moves focus, ←/→ adjusts, Enter/Space
  toggles, `?` help. No key only one model responds to. A readme shortcut that works on
  some devices only says which
- **Focus traversal**: mode → mute → gain → gain lock → gain check (the Level meter) →
  monitor mix → playback level → device extras. The three gain entries are Manual only; in
  Auto the model's Auto Level controls take their place. Models skip entries they lack; they
  don't reorder them because it "reads better" there
- **Summary**: the Main tab's Summary is one ordered `SummaryRow` list; a model picks its
  rows in `summary_rows()` but can't reorder them
- **Labels, units, formatting**: "Gain", "Monitor Mix", "Denoiser" are spelled the same
  everywhere. dB values, percentages, and enum names render through the same code path
- **Status and error wording**: same phrasing for the same condition on every model

**Before adding anything model-specific, in order:**

1. Do other models have this capability under a different vendor name? Use the existing
   shurectl name and control. Vendor naming stops at `protocol.rs` and `src/protocol/`.
2. Can an existing shared helper render it? Extend the helper (see Shared drawing helpers
   below).
3. A per-model `draw_*` fork, if genuinely required, keeps its siblings' block order,
   borders and spacing; don't start it by copying one and tweaking strings.
4. Update every `DeviceModel` match (`reset_focus_for_tab()`, `focus_next()`, `focus_prev()`,
   the `draw_main_left_*` variants, `summary_rows()`, `draw_info_tab()`, preset
   serialization), then check `--demo` on all six models.

**Shared drawing helpers.** A control that exists on more than one model is drawn through
one of these; extend it with a parameter rather than forking a near-copy, and pass behaviour
in rather than hardcoding a model name in it:
`draw_mode_mute_row()` (`draw_mode_block()`, `draw_mute_block()`), `draw_gain_gauge()`,
`draw_monitor_mix_gauge()`, `draw_gain_lock_block()`, `draw_config_lock_block()`,
`draw_phantom_block()`, `draw_auto_controls()`, `segmented_span()`, `draw_main_shared()`;
block styles `focus_border()`, `focus_block()`, `alert_block()`, `card_block()`; sliders
`slider_gauge()`; Dynamics cards `draw_card_grid()`; focus hints `with_hint()`; EQ
`eq_band_column()`; click targets `control_rows()`.
