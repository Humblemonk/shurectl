# shurectl

Terminal UI configurator for Shure USB audio interfaces (MVX2U Gen 1/Gen 2, MV6, MV6 Gen 2,
MV7, MV7+) on Linux, macOS and Windows, all three covered by CI. Talks to the device
directly over USB HID, replacing the Windows/Mac-only ShurePlus MOTIV Desktop app.
Single-crate Rust binary. Prefer the simple, obvious solution over clever abstractions.

File-specific detail lives in `.claude/rules/`. Read the matching file before editing:
`protocol.md` for `protocol.rs`/`src/protocol/`/`device.rs`/`probe.rs` (HID packet format,
the checklist for adding a command, usbmon debugging), `meter.md` for `meter.rs`,
`gain_check.rs` and the meter code in `main.rs`, `presets.md` for `presets.rs` and the
preset load wherever it lives (`apply_binary_preset()` in `main.rs`, `load_mv7_preset()` in
`device.rs`, the load box in `ui.rs`), `ui.md` for `ui.rs` and `app.rs` (MOTIV Mix palette,
controls, what every model shares). Claude Code loads these only when a matching file is read, so
anything a reviewer must know from a diff alone belongs in **Review** below.

## Commands

```
cargo run -- --demo mv7plus     # no hardware; also mvx2u, mvx2u-gen2, mv6, mv6-gen2, mv7
cargo run -- --list             # list connected devices
scripts/check.sh                # verification gate; CI runs the same script
```

Run `scripts/check.sh` before calling any change complete. It runs clippy and `cargo build`
with `--all-targets --features probe,qa` (without them clippy skips `shurectl-probe` and
the `--qa` harness), then `cargo fmt --check`, `cargo test` and the end-to-end scenarios;
any warning fails it, test code included. Change the gate in the script, not in docs or CI.

- CI also runs jscpd (budget 3% in `.github/linters/.jscpd.json`, 1.6% on 2026-11-09):
  `npx jscpd -c .github/linters/.jscpd.json .`. Fix duplication by extending a shared
  helper; don't raise the threshold.

## Architecture

```
src/
  main.rs       # Entry point, CLI args, event loop, apply_action()
  app.rs        # App state: Tab, Focus, DeviceAction; DeviceState lives in protocol.rs
  cli.rs        # One-shot commands: --json, --mute, --preset, --mode, --gain, monitor levels
  device.rs     # hidapi wrapper: open device, send/receive HID reports
  meter.rs      # cpal capture: dBFS metering, RollingWindow, PeakWindow
  mouse.rs      # HitMap from the last rendered frame; clicks/wheel → the same key actions
  presets.rs    # Host-side presets: TOML load/save/delete, PresetSlot
  protocol.rs   # Packet encoding, CRC-16/ANSI, command constructors, apply_response()
  protocol/mv7_text.rs   # Original MV7's ASCII command shell, and its stand-in for the fake
  protocol/fake_wire.rs  # Request parsing, reply framing for fake_hid.rs (tests and qa only)
  ui.rs         # ratatui rendering: the tabs in Tab::ALL + help overlay + device picker
  ui_renders.golden  # Render hashes checked by ui.rs `renders_match_golden`
  bin/probe.rs  # Maintainer-only HID address sweeper, built only under `--features probe`
  firmware.rs   # Info tab firmware check: background lookup in Shure's online archive
  gain_check.rs # Level meter's Enter or `g`: listens, suggests a gain in a card; never writes
  picker.rs     # Startup device picker state and keys: several devices connected, waiting for one, or one refused
  fake_hid.rs   # Fake device behind device.rs's HidTransport (tests and `--features qa` only)
  harness.rs    # `--qa` JSON-lines driver over the real event loop step (tests and qa only)
tests/
  e2e.rs        # Runs tests/scenarios/*.jsonl through `shurectl --qa` per model; PTY smoke
  scenarios/    # One JSON-lines file per scenario
  fixtures/     # Older preset files, preset-loads.golden, firmware-archive.json (see Testing)
```

**Control flow:** key event → `step()` → `handle_key()` → `DeviceAction` → `apply_action()`
(main.rs) → `device.rs` → `HidTransport` → `protocol.rs` packet. `run_event_loop()` and the
`--qa` harness both call `step()`; only the harness swaps in a fake transport and clock.

**Layering rules (strict):**
- `apply_action()` in `main.rs` is the *only* place that writes to the device. Never call
  `device.rs` from `ui.rs`, `app.rs` or `mouse.rs`. Mouse input only maps to key actions.
- Raw protocol byte values live *only* in `protocol.rs` and its submodules in
  `src/protocol/`, as named constants. The one exception is `src/bin/probe.rs`, which keeps
  its own USB IDs, GET command bytes and `KNOWN_FEATURES` address table for its sweep.
  Declare a new submodule with `#[path]` like the others, or `shurectl-probe` won't build.
- `shurectl-probe`, `--qa` and `fake_hid.rs` must never ship to end users via `cargo install`
  or Homebrew. Keep the `probe`/`qa` features and `cfg(any(test, feature = "qa"))` gates intact.
- Never write firmware-update packets: their bytes are left out on purpose (readme, Credits).

**Demo mode:** `--demo` runs with `device: None`, and `send_if_connected()` silently succeeds.
State changes still apply; only HID writes are skipped. Demo mode must stay fully navigable.

**Connection state:** `poll_presence()` checks the OS device list every 2 s, with no HID
traffic. A device back is reconnected a poll later via `DeviceAction::Reconnect` (`r` does it
now), so `apply_action()` stays the only writer. Only a `device::Disconnected` error marks it
disconnected (then only Mute is sent: `refused_while_disconnected()`); a refusal doesn't.

**Live poll:** `poll_live()` reads mute, mode, gain and the monitor levels every second
while connected (`read_live()`), skipping a turn while another shurectl holds the device, so
a change made elsewhere shows without `r`. It only reads: an unusable answer is ignored and a
`Disconnected` marks the device disconnected. A mode change it sees re-reads everything; a
mode switch from the TUI or `--mode` re-reads what the model needs (`resync_after_mode()`). A
TUI write pushes the next poll back a second, so a gain or level step runs it first, in the
write's turn, and writes only if nothing but mute changed (`send_from_tui()`); a relative
CLI step holds one turn from its readback to its write. Per-model detail:
`.claude/rules/protocol.md`.

**Mute** is a fixed write (`ActionKind`), allowed before a readback in the TUI and CLI, as
refusing it would leave the mic live (not where nothing can be sent: `App::shows_no_controls()`). A
mute nothing could read back shows OFF, never Muted over a live mic (`recover_from_failure()`).

**Focus model:** `Tab` is the panel, `Focus` the control in it. `adjust_focused()` (←/→) and
`toggle_focused()` (Enter/Space) return `Option<DeviceAction>`; `None` is a UI-only change.
Name editing lives in `main.rs::key_action()`: chars (`q` included) append, Enter commits, Esc
or a click away cancels.

**Adding a command:** follow the seven-step checklist in `.claude/rules/protocol.md`, in
order. Two of its steps are enforced by tests that fail until they are done.

## Command line

The CLI stays small: one-shot commands for scripts, hotkeys and Stream Deck buttons, with no
long-running modes and no general get/set (maintainer decisions 2026-10-23 and 2026-10-24, after
#58 and #126). `--json` prints identity, mute and the settings as `PresetSlot` serializes them
(EQ band gains converted from tenths to dB), so a new preset field shows there with no extra
work. Only mute, preset loading, mode, gain, Monitor Mix and Playback Level are written;
don't add another, or a flag that repeats one. Every write goes through `apply_action()` behind
`App::offers()` (`cli.rs`), so the CLI changes only what the TUI would change right now.

## Cross-Device UI Consistency

A user owns one device but reads one readme, help overlay and set of screenshots, and every
model-specific branch is one more `DeviceModel` match to keep in step.

**The rule:** any control that exists on more than one model has identical label, units,
value formatting, keybinding, and position relative to its neighbours on all of them. Only
genuinely device-exclusive hardware features may differ.

Intended differences (hardware, not divergence; don't flag them):

- Gain: 0–60 dB on the MVX2U Gen 1 and Gen 2, 0–36 dB elsewhere; 1.5 dB steps on the MV7
- EQ band steps: 0.5 dB on the MVX2U Gen 2, 2 dB on the Gen 1 and MV6 Gen 2
- "Monitor Mix" (a balance) on the MVX2U Gen 1 and MV7; "Mic Level" on models with Playback Level
- "Auto Gain" (MVX2U Gen 1) and "Target Level" (MV6 Gen 2): one setting at FEAT_AUTO_GAIN,
  labelled per model, as MOTIV labels it Gain (Quieter / Normal / Louder) on the Gen 1 and
  Target Level on the MV6 Gen 2 (MOTIV screenshots; Gen 1 values per shux)
- EQ and Dynamics locked in Auto only on the MVX2U Gen 1 and MV7 (`is_tab_locked()`)
- Tabs and controls hidden per model, as the readme's Device support table lists

What every model shares (tab order, keys, focus traversal, Summary order, labels, drawing
helpers, status wording) and the steps to take before adding anything model-specific are in
`.claude/rules/ui.md`. Read it before changing `ui.rs` or `app.rs`.

**Hiding vs. locking** (the convention from `draw_tabs()`, applied to controls too):

- Permanently unsupported on this hardware → hide it (Reverb on non-MV7+, LED on models
  without LED settings, Factory Reset except on the MV7+, MV6 Gen 2 and MVX2U Gen 2)
- Supported but currently unavailable → show it with 🔒 and a notice (EQ/Dynamics on Gen 1
  in Auto mode, via `draw_tab_locked_notice()`)
- Never leave a control visible and focusable but inert. It reads as a bug

## Rust Rules

- No `unwrap()`/`expect()` in production paths; no `panic!()` outside tests; no
  `todo!()`/`unimplemented!()` in final code
- No `println!()` once the TUI runs: `eprintln!()` only at startup, and the TUI status bar
  after that. The one-shot commands (`--list` and those in `cli.rs`) and `shurectl-probe`
  print results to stdout so scripts can read them
- `anyhow::Result<T>` for all fallible functions
- Prefer borrowing; justify every `.clone()`
- Exhaustive match arms; no wildcard `_` that silently swallows variants. Check models with
  `DeviceModel::has_*()` or an exhaustive match, never with `==`, `matches!` or a `_` arm
  beside a model name, which a new model slips past
- Meaningful names (`gain_db` not `g`); delete replaced code, no versioned function names
- Validate packet arguments before encoding (clamp, don't panic)
- `ratatui`: use `Frame::render_widget()`, not direct buffer writes. `crossterm`: handle
  `KeyEventKind::Press` only

## Testing

| Situation | Approach |
| --- | --- |
| New protocol command | One roundtrip test in `protocol.rs` (MV7: `src/protocol/mv7_text.rs`) first: the packet bytes (match a usbmon capture when there is one) and `apply_response()` decoding the reply. Length and CRC come from `build_packet()`, so don't re-test them per command |
| Packet encoding changes (`build_packet()`, `build_packet_hdr0()`, `crc16_ansi()`) | Test CRC correctness and the 64-byte length invariant there |
| State decode changes | Test `apply_response()` with hand-crafted response buffers |
| User-visible behaviour (keys, focus, clicks, status, packet order, reconnects) | A scenario in `tests/scenarios/`, run on every model in its header, with a fake device and in demo mode. Record one with `shurectl --qa` (the `qa` skill, `.claude/skills/qa/SKILL.md`) |
| `ui.rs` rendering changes | `renders_match_golden` must pass unchanged for a refactor. For an intended change, rerun with `UPDATE_GOLDEN=1` and check the listed screens in `--demo`. `every_screen_fits_the_min_size` fails when a screen no longer fits 80×24 (`MIN_SIZE`), or a focus hint is cut mid-word instead of going through `with_hint()` |
| Preset save or load changes (`presets.rs`, `apply_binary_preset()`, `load_mv7_preset()`) | `preset_loads_match_golden` loads every preset source on every model, checks its rules (see the test) and compares the SETs with `tests/fixtures/preset-loads.golden`. For an intended change, rerun with `UPDATE_GOLDEN=1` and read the diff |
| One-shot commands (`cli.rs`) | A unit test in `cli.rs` against the fake device: what is sent, and what is refused with which reason |
| Argument parsing in `main()` (clap) | No new tests. `cli_parses_mute_status_and_preset_slot` stays, as nothing else notices a slot outside 1–4 or a preset combined with a mute being accepted. `pty_smoke` in `tests/e2e.rs` only starts the real TUI and quits it |

Performance is not a concern (~100 ms input-driven tick); benchmark only a bottleneck found.

## Review

Read `.claude/known-issues.md` first: findings already looked at and left on purpose. Don't
report them again without new evidence, and add one there when the maintainer leaves it.

The verification gate and CI already cover clippy, fmt, tests, the end-to-end scenarios and
jscpd; don't report what they catch. `renders_match_golden` proves a `ui.rs` change is
invisible when its golden file is unchanged; a changed golden file lists the screens to look at.

**Severity.** Label each finding and lead with P0 and P1. When there are none, say so
rather than promoting a lower one.

- **P0**: harms hardware, ears or privacy: 48V switched on without the user asking (ribbon
  mics), a gain or level jump from a write based on default or stale state (the 36 dB default
  gain, 996c882, 2.12.0), the mic live while the UI shows Muted, a packet with the wrong
  encoding or address for the model (a800e26, 2.9.0), any firmware-update packet
- **P1**: a setting written, read back or shown wrong on some model (48V switched off
  included), a preset load that stops or skips settings, a panic, a failure reported wrong
  either way, a control visible but inert (see Hiding vs. locking)
- **P2**: users notice, but nothing is written or shown wrong: misleading status, help or
  readme wording, a refusal without its reason, a cross-model UI divergence, noticeable
  slowness. Also a broken Rust rule or regression trap that makes a P0/P1 likely later
  (`_` over `DeviceModel`, a raw byte outside `protocol.rs`, `src/protocol/` and the probe's
  own tables, `unwrap()` in production)
- **P3**: no effect on users yet: naming, comments, duplication within the jscpd budget,
  refactor preferences. List them in one line at the end, or leave them out

**Regression traps.** Check every diff that touches these:

- **Readback order**: changing a `getters` slice, `reports_after_confirm()`, or reply routing
  can shift every later GET by one packet (481dc76, 2.10.0). Replies route by address; the
  prefix byte routes only FEAT_MIX 0x03 (Playback Mix; evidence in `.claude/rules/protocol.md`).
  `get_state()` fails unless every required GET got a usable reply, so no writable field is
  left at its default (36 dB gain). It waits for the input to go quiet first, `send_get_past_strays()`
  skips reports that can't be the GET's answer (a late reply, or one MOTIV caused), and all
  device I/O takes `ShureDevice::exclusive()`, one shurectl at a time (`.claude/rules/protocol.md`).
  Whether every GET is answered at its own address is unconfirmed, so don't add a general
  address check without captures. `query_as()` with `Need::Optional` is for a GET unchecked
  on that model or missing from some firmware: its field is an `Option` left `None`, so
  nothing shows, saves or writes a default.
- **Gain Lock**: a locked device ignores gain writes. `apply_binary_preset()` unlocks,
  writes the gain, then re-locks straight away (835c213 in 2.9.1, 551a5ae in 2.10.0). Don't
  reorder it.
- **New `PresetSlot` field**: files saved before it existed, or on a model without it, must
  not zero the setting on load (73476a4, 2.9.1). A per-model setting is an `Option`, saved
  only in `from_device_state()`'s `match` for models that have it. Check `#[serde(default)]`
  and `apply_to_device_state()`.
- **Failed writes**: `recover_from_failure()` puts back the key's `before` snapshot only for
  a write that clearly didn't land: `Disconnected` (Mute then OFF, as on every loss:
  `forget_on_loss()`), the MV7's `Rejected`, or `Busy` (then unread until `r`, a busy mute
  OFF). Anything else, `WriteLanded` included, re-reads or marks unread. `step()` writes a
  pending wheel step first, so a snapshot holds only its own change.
- **Model checks**: a wildcard `_` over `DeviceModel` sent the MV6 Gen 2 the wrong EQ
  encoding (a800e26, 2.9.0). See Rust Rules.
- **Held keys**: most terminals send a held key's repeats as presses. An Enter confirms a prompt only
  when it stands alone (`ENTER_ALONE_AFTER`), and a held arrow's repeats on a level merge behind a
  slow write (`held_arrow` in `step()`). A new prompt goes through `prompt_open()`. The last
  key pressed in the picker acts on nothing until it is let go (`LoopState::picker_key`), also when
  the device opened by itself. Time the loop was busy while input waited isn't a pause
  (`input_waited()`).
- **Click targets**: `mouse.rs` regions come from drawn rows. Short terminals squash blocks;
  check heights from 24 (`MIN_SIZE`) up to 50 (bc3bb3f, 2.10.0). Below 80×24 only a notice draws.
- **Colors** (`.claude/rules/ui.md`): `C_*` constants only, no raw `Color::Rgb` (MV7+ LED
  sliders excepted). Lime only for focus and active states; values stay white. Red and amber
  mean errors and cautions, never decoration. Readable text needs 4.5:1; `C_DISABLED` doesn't.
- **Stale prose**: when a capability moves between models, update the doc comments, help
  overlay, status strings, Info tab and readme row too. Most "tidy" commits fix this.
- **Hardware claims**: a diff that states or copies a claim about device behaviour with
  neither its evidence nor "unconfirmed" (see **Workflow**). Check a copied claim's source.

**Intentional, don't flag:**

- A preset's Playback Mix of 0 means "not saved", not 0%
- `ACK_TIMEOUT_MS` is 15 ms on every model
- `unsafe` `dup`/`dup2` in `meter.rs` (silences ALSA/JACK probing)
- `send_if_connected()` succeeding silently in demo mode
- `firmware.rs` contacting Shure's firmware archive once at every non-demo start of a
  compared model, with no opt-out and no retry. The request names every compared model, so
  it says a supported Shure device is connected but not which
- The MV7 bypassing `send_set()`/`send_get_past_strays()` for its text shell
- Factory Reset not marking the device disconnected; the presence poll handles the reboot
- `load_mv7_preset()` reading the mic itself, more than once, instead of trusting the TUI's
  possibly stale copy
- The MV7 Limiter (block `1F`) being read and written though unconfirmed on hardware: its ID
  and values come from Shure's `DSP-Settings-MV7.xml` (via schlarpc/shure-mv7-firmware-re),
  and it stays as is until MV7 users report back
- Presets saved before 2.13.1 applying every per-model setting they hold, and before 2.12.0
  `phantom_power = false`, even from a model without it; nothing records which model saved them
- `fake_hid.rs` agreeing with `protocol.rs` by construction: it proves sequencing and
  routing, never that a packet is right. Don't cite it as protocol evidence
- A read confirmed only on a device's current firmware being required: shurectl supports only
  the latest firmware Shure ships (maintainer decision 2026-10-27), so "may fail on older
  firmware" isn't a finding. The MV7+ Mute Button's pre-1.4.0 handling (2.14.0) predates this
- `_` arms beside a model name in `focus_next()` and `focus_prev()`: a missed model gets a
  wrong focus order, which `--demo` shows at once. A new model sets them by hand (`CONTRIBUTING.md`)

## Workflow

- For non-trivial features, explore the relevant code and confirm a plan before implementing.
- If a byte offset or command value is uncertain, say so and propose a usbmon capture, not a guess.
- A comment, doc, changelog line or commit message that says how a device behaves names its
  evidence: a usbmon capture, a probe run or a test on hardware, with the model and date
  ("probed 2026-10-12 on the MV6 Gen 2"). Without evidence it says "unconfirmed". An
  explanation that fits a result is not evidence: "the MV6 answers its Mic Level only after
  a SET" explained a probe bug and was repeated for six months (0c3a0de, 2.13.2).
- The maintainer tests on an MVX2U Gen 2 only (as of 2026-11-16; the MV6 Gen 2 is gone). For
  what tests can't cover (HID I/O, acks, reconnects, preset loads), give numbered on-device
  steps and the expected result. Say when only another model can (owners run `shurectl-probe`).
- Commit messages follow **Commits** in `CONTRIBUTING.md`: a plain imperative subject saying
  what changes for the user, no type prefix; the body says why and names the models affected.
- `doc/CHANGELOG.md` is for people who use shurectl: only changes they can see or feel, in
  the UI's words (no GETs, readback or function names; those go in the commit message), with
  a one-line summary and an **Upgrading** note when they must act. Draft under the next
  version's heading (`## x.y.z — YYYY-MM-DD`), not "Unreleased"; ask unless `Cargo.toml` has it.
- Review a change that touches device writes, readback, presets or a release in a session
  that didn't write it: give it the diff, the intent and the hardware results, not the
  author's conclusions about whether the code is right. Pick the `/code-review` level (other
  agents: nearest equivalent) by the worst severity under **Review** the diff could cause,
  never by its size, and the higher when two fit. Never `xhigh`, `max` or `ultra`: too costly.
  - Docs- or test-only: skip the review.
  - `low`: no write, readback or preset path touched (rendering, mouse, meter, CLI output).
  - `medium`: device writes, readback, the live poll or presets: where a P1 could come from.
  - `high`: where a P0 could come from: packet bytes, addresses or MV7 commands in
    `protocol.rs` or `src/protocol/mv7_text.rs`, reply routing or a `getters` slice, the
    mute, gain, level or 48V write paths, the Gain Lock order in `apply_binary_preset()`,
    `recover_from_failure()`. Also a release, over every commit since its last `vX.Y.Z` tag
    (or, where the tag is missing, the last `Release x.y.z:` commit: `git log --grep='^Release '`).
- Before a release, run the `qa` skill over all six models; record each bug as a scenario.
