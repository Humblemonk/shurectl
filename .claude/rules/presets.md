---
paths:
  - "src/presets.rs"
  - "src/main.rs"
  - "src/device.rs"
  - "src/ui.rs"
---

# Presets

TOML files in `~/.config/shurectl/presets/`, 4 fixed slots (`preset_1.toml`–`preset_4.toml`).

- **Mirror types:** `presets.rs` defines `Ser*` enums with serde derives, so `protocol.rs`
  types stay serde-free and the on-disk format is decoupled from internal enum changes
- `PresetSlot` captures all DSP settings from `DeviceState`. Identity (serial number,
  firmware version, device name) isn't saved, so a load keeps the device's own. Neither is
  mute: it is live state, and a load must never mute or unmute the mic. Older files still
  hold `muted`, which loading ignores. The Mute Button setting (Works / Ignored) is saved
- **Per-model settings** are `Option`s, saved only by a model that has the setting (the
  `match` in `from_device_state()`, which mirrors `main.rs::apply_binary_preset()` and the
  MV7's `setting_changes()`). `None` keeps the device's value on load, so a preset from
  another model can't reset what that model lacks (Gain Lock, Mute Button, Limiter;
  checked on hardware between the MVX2U Gen 2 and MV6 Gen 2). The summary leaves `None`
  parts out. A new per-model field goes in that `match` and that load too
- **Phantom power** is per-model, saved only on models with `has_phantom_power()`, so a
  mic's preset can't cut power to a condenser mic
- **Loading** writes only what the preset saved (`apply_binary_preset()`), never the shown
  state's copy, which may be stale. The MV7 applies the preset onto its own fresh readback
  (`load_mv7_preset()`)
- **A load that fails partway** isn't rolled back. `App::load_cut_short` keeps the settings from
  before it, and the next full readback (`reload_state()`) compares what both states read
  (`settings_differ()`): if any changed, its status starts with `LoadCutShort::note()`, which also
  says when Gain Lock was left off (the failure came between the unlock and the re-lock).
  `App::partly_loaded` then keeps that load's "before" until a load finishes, so a retry that fails
  too is still measured against it
- **Fitting** a preset to a model's state is `PresetSlot::for_load()` then
  `apply_preset_to_state()`, here, used by the load, the TUI's load box
  (`ui.rs::draw_preset_load_box()`) and `PresetSlot::summary()`, so cards and the box list
  exactly what the load sets. Change the fitting only there. The box compares against the
  shown state, which can be stale for settings the live poll doesn't read. It lists what the
  load writes: on the binary models every saved setting whatever the mode, noted "(in Manual)"
  where the target mode doesn't use it; on the MV7 only what the target mode uses
  (`ui.rs::load_writes_every_mode()`). Change that function when either load path changes what
  it writes
- **Gain Lock**: a locked device ignores gain writes, so `apply_binary_preset()` unlocks,
  writes the gain, and re-locks straight away. A preset without Gain Lock re-locks to the
  shown setting
- **EQ band switches** (`SerEqBand::enabled`) exist only on the MVX2U Gen 1, so only it
  saves them and only it is sent them (`write_eq_bands()`); the Gen 2 and MV6 Gen 2 save
  and get band gains alone
- **New fields** need `#[serde(default)]`, and `apply_to_device_state()` must keep the
  current value when the field is missing. Older files otherwise zero it on load (Playback
  Mix 0 = not saved, 73476a4, 2.9.1)
- **Monitor Mix** is a balance on the MVX2U Gen 1 and MV7 but the Mic Level elsewhere.
  `monitor_mix_is_mic_level` records which (`from_device_state()` takes the model), and
  `apply_preset_to_state()` skips a Monitor Mix of the other kind, without writing it.
  `None` (older files) loads as before
- **Playback Level** is saved only with `has_playback_mix()`, else 0, and ignored in a file whose
  `monitor_mix_is_mic_level` is false (`saved_playback_mix()`): it came from a third model
- **Older files** hold every field from every model and still apply them all: before
  2.12.0 that includes `phantom_power = false`, before 2.13.1 every other per-model setting.
  Nothing in them records which model saved them
- **Missing Monitor Mix**: `monitor_mix` is an `Option` too, though every model saves it, so a
  hand-edited file without it keeps the device's level instead of setting 0%
- **Mic Position and Tone** are reported by the MV7 only in Auto Level, so it saves them (and
  `--json` prints them) only in Auto or once known (`DeviceState::auto_level_known`)
- **LED pulsing theme** (MV7+) can't be read, so `DeviceState` holds `None` until it is chosen
  in shurectl or loaded, and a preset saved then leaves it out. Presets saved by 2.21.2 or
  older may hold a `shure` nobody chose; nothing in them says so
- **Files change while the TUI runs** (hand edits, another shurectl): `reread_presets()` in
  `main.rs` reads all four again when the Presets tab opens and before `s`, `d` or Enter acts on
  a slot (`handle_key_on_fresh_presets()`). When the slot no longer holds what the screen
  showed, `s` and `d` only show it and ask for the key again, so neither destroys a preset
  nobody saw. A rename writes only the name into what the file holds then
- A file error is one line, cause first and path last (`file_error()`, `load_preset()`), as the
  status bar cuts off the end
- `load_all_presets()` runs at startup; missing files → `None`. A file that doesn't parse is
  `None` too, with the reason in `App::preset_problems`: its card shows it, `s` refuses to save
  over it, and `d` deletes it. A folder that can't be used (`PresetProblem::Folder`) has no file to
  delete: `s` tries again
- `DeviceAction` variants: `SavePreset`, `LoadPreset` (applies, then sends a SET for each
  saved setting; the MV7 only the changed ones), `DeletePreset`, `PersistPresetName`
