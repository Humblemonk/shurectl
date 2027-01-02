//! One-shot commands: `--json`, `--mute`, `--preset`, `--mode`, `--gain`,
//! `--monitor-mix` and `--playback-mix`. Each run opens the device, does what
//! it was asked and exits, for scripts, hotkeys and Stream Deck buttons.
//!
//! The command line stays small (see AGENTS.md): the JSON is the preset
//! format plus identity and mute, and only these settings are written. Every
//! write is the `DeviceAction` the TUI would send, through `apply_action()`,
//! and is refused first unless the TUI would send it right now
//! (`App::offers()`), so gain in Auto Level mode or under Gain Lock never
//! reaches the device.

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

use crate::app::{App, DeviceAction, Focus};
use crate::device::{Exclusive, ReadbackFailed, ShureDevice};
use crate::presets::{self, PresetSlot};
use crate::protocol::{DeviceState, InputMode};

/// Mute action for the `--mute` flag.
#[derive(Debug, Clone, Copy, PartialEq, clap::ValueEnum)]
pub enum MuteAction {
    /// Flip the current mute state.
    Toggle,
    /// Mute the microphone.
    On,
    /// Unmute the microphone.
    Off,
    /// Print the current state (`on` or `off`) without changing it.
    Status,
}

/// Input mode for the `--mode` flag.
#[derive(Debug, Clone, Copy, PartialEq, clap::ValueEnum)]
pub enum ModeChoice {
    Auto,
    Manual,
    /// Switch to the other mode.
    Toggle,
}

/// A value for `--gain` and the level flags: a value to set, or a number of
/// presses of → (`+N`) or ← (`-N`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Amount {
    To(f64),
    By(i32),
}

/// clap's parser for an `Amount`: `24`, `24.5`, `+2` or `-1`.
pub fn parse_amount(text: &str) -> Result<Amount> {
    let text = text.trim();
    let wrong = || anyhow!("expected a value, or +N/-N steps, got {text:?}");
    let steps = |digits: &str| digits.parse::<i32>().map_err(|_| wrong());
    if let Some(digits) = text.strip_prefix('+') {
        // `+-3` would otherwise parse as 3 steps down.
        if digits.starts_with(['+', '-']) {
            return Err(wrong());
        }
        return steps(digits).map(Amount::By);
    }
    if text.starts_with('-') {
        return steps(text).map(Amount::By);
    }
    text.parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
        .map(Amount::To)
        .ok_or_else(wrong)
}

/// What a one-shot run was asked to do.
#[derive(Debug, Default)]
pub struct Request<'a> {
    /// `--device`: a path from `--list`, or a serial.
    pub device: Option<&'a str>,
    pub json: bool,
    pub mute: Option<MuteAction>,
    /// A 1-based preset slot.
    pub preset: Option<u8>,
    pub mode: Option<ModeChoice>,
    pub gain: Option<Amount>,
    pub monitor_mix: Option<Amount>,
    pub playback_mix: Option<Amount>,
}

impl Request<'_> {
    /// Whether anything here asks for a one-shot run instead of the TUI.
    pub fn is_one_shot(&self) -> bool {
        self.json || self.mute.is_some() || self.preset.is_some() || self.writes_settings()
    }

    /// Whether a full readback is needed: anything beyond mute alone.
    fn combined(&self) -> bool {
        self.json || self.preset.is_some() || self.writes_settings()
    }

    /// Whether a write steps from the value read: `--mode toggle`, or a
    /// relative `--gain`, `--monitor-mix` or `--playback-mix`.
    fn steps_from_reading(&self) -> bool {
        matches!(self.mode, Some(ModeChoice::Toggle))
            || [&self.gain, &self.monitor_mix, &self.playback_mix]
                .iter()
                .any(|amount| matches!(amount, Some(Amount::By(_))))
    }

    fn writes_settings(&self) -> bool {
        self.mode.is_some()
            || self.gain.is_some()
            || self.monitor_mix.is_some()
            || self.playback_mix.is_some()
    }
}

/// Run a one-shot request. With `--json`, stdout carries only JSON: the
/// state after any writes, or `{"error": …}` and exit status 1. Without it,
/// each write prints the TUI's status line, and errors go to stderr.
pub fn run(request: &Request) -> Result<()> {
    let opened = || -> Result<(Option<(usize, PresetSlot)>, ShureDevice)> {
        let preset = requested_preset(request)?;
        Ok((preset, open(request.device)?))
    };
    if !request.json {
        let (preset, dev) = opened()?;
        return execute(request, preset, dev, &mut |line| outln!("{line}")).map(|_| ());
    }
    let printed = opened()
        .and_then(|(preset, dev)| execute(request, preset, dev, &mut |_| {}))
        .and_then(|app| state_json(&app));
    match printed {
        Ok(value) => outln!("{value}"),
        Err(e) => {
            outln!("{}", json!({ "error": format!("{e:#}") }));
            std::process::exit(1);
        }
    }
    Ok(())
}

/// The slot `--preset` names and its preset, read before the device is opened:
/// an empty slot or a file that won't parse is an error of its own.
fn requested_preset(request: &Request) -> Result<Option<(usize, PresetSlot)>> {
    let Some(number) = request.preset else {
        return Ok(None);
    };
    let index = usize::from(number) - 1;
    let slot =
        presets::load_preset(index)?.with_context(|| format!("Preset slot {number} is empty."))?;
    Ok(Some((index, slot)))
}

/// Refuse a combination that asks two things at once. `main()` reports it as
/// an argument error, as clap does the other conflicts.
pub fn check(request: &Request) -> Result<()> {
    if request.mute == Some(MuteAction::Status) && request.combined() {
        bail!("--mute status reads the mute state alone; it can't be combined with other options");
    }
    Ok(())
}

/// Print one line of a one-shot command's output. A reader that closed
/// stdout early (`shurectl --list | head -1`, a wrapper that doesn't wait for
/// the output) isn't this run's failure: the line is dropped, and the writes
/// and the exit code still say what happened, where `println!` would panic.
pub fn print_line(line: std::fmt::Arguments) {
    use std::io::Write;
    let _ = writeln!(std::io::stdout().lock(), "{line}");
}

/// `println!` through [`print_line()`].
macro_rules! outln {
    ($($arg:tt)*) => {
        $crate::cli::print_line(format_args!($($arg)*))
    };
}
pub(crate) use outln;

/// Do what `request` asks, reporting each write's status line. Returns the
/// app, whose state is what the device has after the writes.
fn execute(
    request: &Request,
    preset: Option<(usize, PresetSlot)>,
    dev: ShureDevice,
    report: &mut dyn FnMut(&str),
) -> Result<App> {
    let mute = request.mute;
    let mut app = App {
        device_model: dev.model,
        // Nothing has been read yet: only writes that need no readback can go.
        state_unread: true,
        ..App::default()
    };

    // Mute alone reads at most the mute state, so a cough button stays fast.
    if !request.combined()
        && let Some(action) = mute
    {
        // A toggle holds one turn at the device from its read through its
        // write, so two at once (a double press) can't both read the same
        // state and leave the mic live.
        let turn = toggle_turn(action, Some(&dev))?;
        let muted = match action {
            MuteAction::On => true,
            MuteAction::Off => false,
            MuteAction::Toggle => !read_muted(&mut app, &dev)?,
            MuteAction::Status => {
                report(if read_muted(&mut app, &dev)? {
                    "on"
                } else {
                    "off"
                });
                return Ok(app);
            }
        };
        let mut device = Some(dev);
        // Printed once the turn is over, so a slow reader of stdout never
        // keeps the device locked.
        let mut said = Vec::new();
        write(
            &mut app,
            &mut device,
            "--mute",
            DeviceAction::SetMute(muted),
            |state| {
                state.muted = muted;
            },
            &mut |line: &str| said.push(line.to_owned()),
        )?;
        drop(turn);
        said.iter().for_each(|line| report(line));
        return Ok(app);
    }

    let mut device = Some(dev);
    let mut progress = Progress::new(request);
    // Mute first, before even the other values are checked: it needs no
    // readback (AGENTS.md, Mute), so a bad value, a failed readback or a
    // refusal later never leaves the mic live. clap keeps --preset apart.
    // As for mute alone: one turn from a toggle's read through its write.
    let turn = match mute {
        Some(action) => {
            toggle_turn(action, device.as_ref()).map_err(|e| progress.fail(&["--mute"], e))?
        }
        None => None,
    };
    let mute_to = match mute {
        Some(MuteAction::On) => Some(true),
        Some(MuteAction::Off) => Some(false),
        Some(MuteAction::Toggle) => match device.as_ref() {
            Some(dev) => {
                Some(!read_muted(&mut app, dev).map_err(|e| progress.fail(&["--mute"], e))?)
            }
            None => None,
        },
        // Refused above when combined; alone it returned already.
        Some(MuteAction::Status) | None => None,
    };
    // Printed once the turns are over, as for mute alone.
    let mut said = Vec::new();
    if let Some(muted) = mute_to {
        write_mute(&mut app, &mut device, muted, &mut |line: &str| {
            said.push(line.to_owned())
        })
        .map_err(|e| progress.fail(&["--mute"], e))?;
        progress.applied.push("--mute");
        // A toggle whose mute read fell back to a full readback read before
        // this write: read again after it, so Muted shows only when the
        // device says so too (`write_settings()`).
        app.state_unread = true;
    }
    // Check values before taking the steps' turn: an out-of-range value or
    // unsupported flag fails at once without waiting for the device's lock.
    // A --mode toggle or a relative step works from the readback, so it
    // holds one turn at the device from that read through its last write, as
    // --mute toggle does: two at once (a double press) can't both step from
    // the same value. Taken before a toggle's turn ends (nested, it doesn't
    // wait), so nothing comes between a toggle's read and the steps' readback.
    let steps_turn = check_values(request, &app).and_then(|()| match device.as_ref() {
        Some(dev) if request.steps_from_reading() => dev
            .exclusive()
            .context("Could not read device state")
            .map(Some),
        Some(_) | None => Ok(None),
    });
    let steps_turn = match steps_turn {
        Ok(steps_turn) => steps_turn,
        Err(e) => {
            drop(turn);
            said.iter().for_each(|line| report(line));
            return Err(progress.fail(&[], e));
        }
    };
    drop(turn);
    if steps_turn.is_none() {
        said.drain(..).for_each(|line| report(&line));
    }
    let result = if steps_turn.is_some() {
        write_settings(
            request,
            preset,
            &mut app,
            &mut device,
            &mut progress,
            mute_to,
            &mut |line: &str| said.push(line.to_owned()),
        )
    } else {
        write_settings(
            request,
            preset,
            &mut app,
            &mut device,
            &mut progress,
            mute_to,
            report,
        )
    };
    drop(steps_turn);
    said.iter().for_each(|line| report(line));
    result.map(|()| app)
}

/// Everything a combined run does after the mute and value check: read
/// the device, then load the preset and write mode, gain and the monitor
/// levels in the TUI's focus order.
fn write_settings(
    request: &Request,
    preset: Option<(usize, PresetSlot)>,
    app: &mut App,
    device: &mut Option<ShureDevice>,
    progress: &mut Progress,
    mute_to: Option<bool>,
    report: &mut dyn FnMut(&str),
) -> Result<()> {
    // Read everything, after any mute: `execute()` marks the state unread
    // once it is written, even if a toggle's fallback readback came first.
    if let Some(dev) = device.as_ref()
        && app.state_unread
    {
        read_state(app, dev)
            .context("Could not read device state")
            .map_err(|e| progress.fail(&[], e))?;
    }
    // The readback came straight after the mute's SET, and whether a device
    // applies a write before acking it is unconfirmed (AGENTS.md, Live poll),
    // so either the write or the readback may be stale. Muted shows only when
    // both say so, never over a mic that may be live.
    if let Some(muted) = mute_to {
        app.device_state.muted &= muted;
    }
    check_writes(request, app).map_err(|e| progress.fail(&[], e))?;
    if let Some((index, slot)) = preset {
        app.presets[index] = Some(slot);
        let action = DeviceAction::LoadPreset(index);
        let switched_from = app.device_state.mode;
        write(app, device, "--preset", action, |_| {}, report)
            .map_err(|e| progress.fail(&["--preset"], e))?;
        progress.applied.push("--preset");
        // As after --mode below: whether a mode switch can change mute is
        // unconfirmed, so the JSON mustn't print the mute read before it.
        if request.json
            && app.device_state.mode != switched_from
            && let Some(dev) = device.as_ref()
        {
            read_state(app, dev)
                .context("Could not read the device again after the load")
                .map_err(|e| progress.fail(&[], e))?;
        }
    }
    // The TUI's focus order after mute: mode, gain, then the monitor levels.
    if let Some(choice) = request.mode {
        let switched_from = app.device_state.mode;
        let mode = mode_after(choice, switched_from);
        let action = DeviceAction::SetMode(mode);
        if let Err(e) = write(
            app,
            device,
            "--mode",
            action,
            |state| state.mode = mode,
            report,
        ) {
            // Only a read shows the new mode here: recovery puts the old one
            // back for a switch that didn't land (Disconnected, Rejected,
            // Busy). So the switch landed, its own re-read failed
            // (`resync_after_mode()`), and recovery's re-read worked. If that
            // shows the mute undone, send it again, as after a switch that
            // went through.
            let switched_and_read =
                app.device_connected && !app.state_unread && app.device_state.mode != switched_from;
            if let Some(muted) = mute_to
                && switched_and_read
                && app.device_state.muted != muted
            {
                progress.applied.retain(|flag| *flag != "--mute");
                if let Err(mute_err) = write_mute(app, device, muted, report) {
                    let e = format!("{e:#}");
                    let both = anyhow!(
                        "{}. Sending --mute again failed: {mute_err:#}",
                        e.trim_end_matches('.')
                    );
                    return Err(progress.fail(&["--mode", "--mute"], both));
                }
                progress.applied.insert(0, "--mute");
                progress.mute_resent = true;
            }
            // Unread, a switch that landed shows the new mode, and the mute
            // sent before it wasn't read after it. Refused or busy, it shows
            // the old mode and nothing switched.
            progress.mute_unchecked =
                mute_to.is_some() && app.state_unread && app.device_state.mode != switched_from;
            return Err(progress.fail(&["--mode"], e));
        }
        // Whether every model keeps its gain across the switch is unconfirmed,
        // so read the device again before a gain step or the JSON uses it. The
        // MV7, and the MVX2U Gen 1 and MV6 switching to Manual, are read twice,
        // as apply_action() re-reads them too (`resync_after_mode()`); not
        // worth a model check. This readback also clears the unread mark an
        // unanswered gain read there leaves.
        if mode != switched_from
            && let Some(dev) = device.as_ref()
        {
            // Until the re-read shows it, a mute sent before the switch is
            // unchecked after it.
            progress.mute_unchecked = mute_to.is_some();
            read_state(app, dev)
                .with_context(|| crate::mode_switched_note(mode))
                .map_err(|e| progress.fail(&["--mode"], e))?;
            progress.mute_unchecked = false;
        }
        progress.applied.push("--mode");
        // The mute went before the switch. Whether a mode switch can change
        // mute is unconfirmed on every model (the MV7's resets EQ and
        // compressor), so if the re-read shows it did, send it again. With no
        // switch, a readback that lags the mute's SET isn't a reason to.
        if let Some(muted) = mute_to
            && mode != switched_from
            && app.device_state.muted != muted
        {
            // Not applied any more, so a failure here doesn't say it was.
            progress.applied.retain(|flag| *flag != "--mute");
            write_mute(app, device, muted, report).map_err(|e| progress.fail(&["--mute"], e))?;
            progress.applied.insert(0, "--mute");
        }
    }
    if let Some(amount) = request.gain {
        let tenths = match amount {
            Amount::To(db) => absolute_gain(app, db)?,
            Amount::By(presses) => pressed(app, Focus::Gain, presses).gain_tenths,
        };
        let action = DeviceAction::SetGain(tenths);
        write(
            app,
            device,
            "--gain",
            action,
            |state| state.gain_tenths = tenths,
            report,
        )
        .map_err(|e| progress.fail(&["--gain"], e))?;
        progress.applied.push("--gain");
    }
    if let Some(amount) = request.monitor_mix {
        let mix = match amount {
            Amount::To(value) => absolute_level("--monitor-mix", value)?,
            Amount::By(presses) => stepped_monitor_mix(app, presses),
        };
        // What the device keeps, so the status and `--json` name that: the
        // MV7's 1% and 2% are 0%.
        let mix = app.device_model.monitor_mix_as_stored(mix);
        let action = DeviceAction::SetMonitorMix(mix);
        write(
            app,
            device,
            "--monitor-mix",
            action,
            |state| state.monitor_mix = mix,
            report,
        )
        .map_err(|e| progress.fail(&["--monitor-mix"], e))?;
        progress.applied.push("--monitor-mix");
    }
    if let Some(amount) = request.playback_mix {
        let mix = match amount {
            Amount::To(value) => absolute_level("--playback-mix", value)?,
            Amount::By(presses) => pressed(app, Focus::PlaybackMix, presses).playback_mix,
        };
        let action = DeviceAction::SetMv7PlaybackMix(mix);
        write(
            app,
            device,
            "--playback-mix",
            action,
            |state| state.playback_mix = mix,
            report,
        )
        .map_err(|e| progress.fail(&["--playback-mix"], e))?;
        progress.applied.push("--playback-mix");
    }
    Ok(())
}

/// For `--mute toggle`, the device's lock, held until the caller drops it:
/// its nested reads and writes don't wait or lock again. `None` for the other
/// mute actions, whose one exchange takes its own turn.
fn toggle_turn(action: MuteAction, dev: Option<&ShureDevice>) -> Result<Option<Exclusive>> {
    match (action, dev) {
        (MuteAction::Toggle, Some(dev)) => Ok(Some(
            dev.exclusive().context("Could not read the mute state")?,
        )),
        (MuteAction::Toggle, None) | (MuteAction::On | MuteAction::Off | MuteAction::Status, _) => {
            Ok(None)
        }
    }
}

/// Send `--mute`'s value, as the TUI's Mute control does.
fn write_mute(
    app: &mut App,
    device: &mut Option<ShureDevice>,
    muted: bool,
    report: &mut dyn FnMut(&str),
) -> Result<()> {
    write(
        app,
        device,
        "--mute",
        DeviceAction::SetMute(muted),
        |state| state.muted = muted,
        report,
    )
}

/// The writing flags of one run, in the order they are written, and those
/// written so far, so an error partway through says what landed and what
/// wasn't sent.
struct Progress {
    requested: Vec<&'static str>,
    applied: Vec<&'static str>,
    /// A `--mute` sent before a mode switch whose re-read hasn't shown it.
    mute_unchecked: bool,
    /// A `--mute` sent again after a failed mode switch had undone it.
    mute_resent: bool,
}

impl Progress {
    fn new(request: &Request) -> Self {
        let requested = [
            ("--mute", request.mute.is_some()),
            ("--preset", request.preset.is_some()),
            ("--mode", request.mode.is_some()),
            ("--gain", request.gain.is_some()),
            ("--monitor-mix", request.monitor_mix.is_some()),
            ("--playback-mix", request.playback_mix.is_some()),
        ]
        .into_iter()
        .filter_map(|(flag, asked)| asked.then_some(flag))
        .collect();
        Self {
            requested,
            applied: Vec::new(),
            mute_unchecked: false,
            mute_resent: false,
        }
    }

    /// `e`, then what was applied before it and which flags weren't sent.
    /// `failed` are the flags whose steps failed (none for a check or the
    /// readback): their own message says how far they got (a mode switch
    /// whose re-read failed did switch). The result is
    /// a plain message, without `e`'s types (`Busy`, `Disconnected`): a
    /// one-shot run only prints it, and nothing downcasts it.
    fn fail(&self, failed: &[&str], e: anyhow::Error) -> anyhow::Error {
        let not_sent: Vec<&str> = self
            .requested
            .iter()
            .copied()
            .filter(|flag| !self.applied.contains(flag) && !failed.contains(flag))
            .collect();
        // Nothing landed and no step ran (a bad value, a failed readback):
        // the error alone says the run changed nothing.
        if self.applied.is_empty() && (failed.is_empty() || not_sent.is_empty()) {
            return e;
        }
        let mut message = format!("{e:#}");
        if !message.ends_with('.') {
            message.push('.');
        }
        let applied: Vec<&str> = self
            .applied
            .iter()
            .filter(|&&flag| !(flag == "--mute" && self.mute_resent))
            .map(|&flag| match flag {
                "--mute" if self.mute_unchecked => "--mute (not checked after the mode switch)",
                flag => flag,
            })
            .collect();
        if !applied.is_empty() {
            message.push_str(&format!(" Applied before it: {}.", applied.join(", ")));
        }
        if self.mute_resent {
            message.push_str(" --mute was sent again after it.");
        }
        if !not_sent.is_empty() {
            message.push_str(&format!(" Not sent: {}.", not_sent.join(", ")));
        }
        anyhow!(message)
    }
}

/// Open the device `--device` names, or the only one plugged in.
fn open(selector: Option<&str>) -> Result<ShureDevice> {
    match selector {
        Some(selector) => ShureDevice::open_selected(selector),
        None => ShureDevice::open(),
    }
    .context("Could not open device")
}

/// `reload_state()`, and where it is the first read on this connection
/// (`ShureDevice::has_been_read()`), a failure the device answered names the
/// firmware it read and says to update it: shurectl supports only the latest
/// firmware. A later one doesn't, as the firmware has read fine since.
fn read_state(app: &mut App, dev: &ShureDevice) -> Result<Vec<String>> {
    let first = !dev.has_been_read();
    crate::reload_state(app, dev).map_err(|mut e| {
        if first && let Some(failed) = e.downcast_mut::<ReadbackFailed>() {
            failed.advise_update();
        }
        e
    })
}

/// The mute state, from one read of it alone. When that gets no usable answer
/// (an MV7 slower than the read's 200 ms, unconfirmed), the full readback
/// answers instead, so a toggle never starts from a guess.
fn read_muted(app: &mut App, dev: &ShureDevice) -> Result<bool> {
    match dev.read_mute().context("Could not read the mute state")? {
        Some(muted) => {
            app.device_state.muted = muted;
            Ok(muted)
        }
        None => {
            read_state(app, dev).context("Could not read device state")?;
            Ok(app.device_state.muted)
        }
    }
}

/// Send `action` the way the TUI's control does, if the TUI offers it right
/// now: `change` is what the control changes on screen first, so a write
/// that clearly didn't land puts the old value back (`apply_action()`).
fn write(
    app: &mut App,
    device: &mut Option<ShureDevice>,
    flag: &str,
    action: DeviceAction,
    change: impl FnOnce(&mut DeviceState),
    report: &mut dyn FnMut(&str),
) -> Result<()> {
    if !app.offers(&action) {
        // check_writes() passed the run on the first readback (mute, which
        // goes before it, is always offered), so only a re-read after --mode
        // gets here, with any earlier flags written; execute() says which.
        bail!("{}", refusal(app, flag, &action));
    }
    let is_mute = matches!(action, DeviceAction::SetMute(_));
    let before = app.device_state.clone();
    change(&mut app.device_state);
    // The device was just read and already has this value. Don't send it:
    // the MV7 answers [Failed] to a write that changes nothing. With no
    // device, apply_action() still sets the TUI's status line, and sends nothing.
    let unchanged = app.device_state == before
        && !app.state_unread
        && !matches!(action, DeviceAction::LoadPreset(_));
    let mut no_device = None;
    let target = if unchanged { &mut no_device } else { device };
    crate::apply_action(app, target, action, Some(before));
    if app.status_is_error {
        // A mute the MV7 refused, sent before anything was read: no readback
        // failed, and the refusal is sure the old value still stands
        // (`device::Rejected`).
        let refused = app
            .status_message
            .strip_prefix(crate::STATE_UNREAD_HINT)
            .filter(|_| is_mute && app.mute_unconfirmed.is_none());
        if let Some(refused) = refused {
            bail!("{} Mute is unchanged.", refused.trim_start());
        }
        let mut message = without_tui_hints(&app.status_message);
        // The screen would show the mute read back; say it instead.
        if is_mute && app.device_connected && !app.state_unread {
            if !message.ends_with('.') {
                message.push('.');
            }
            message.push_str(if app.device_state.muted {
                " Mute is ON."
            } else {
                " Mute is OFF."
            });
        }
        bail!("{message}");
    }
    report(&app.status_message);
    Ok(())
}

/// A failure's status line, without the TUI's advice: a one-shot run has no
/// `r` to press, no screen showing OFF, and doesn't wait for a replug.
fn without_tui_hints(status: &str) -> String {
    status
        .replace(
            crate::STATE_UNREAD_HINT,
            "The device's settings couldn't be read back.",
        )
        .replace(&format!(", {}", crate::BUSY_MUTE_OFF), "")
        .replace(
            crate::BUSY_HINT,
            "Try again once the other shurectl is done.",
        )
        .replace(crate::LANDED_HINT, ".")
        .replace(crate::LANDED_MUTE_HINT, ".")
        .replace(crate::MUTE_UNKNOWN_NOTE, "The mute state is unknown.")
        .replace(crate::RECONNECT_HINT, "the device disconnected.")
        .replace(crate::LOST_HINT, "the device disconnected.")
        .replace(crate::READ_BACK_NOTE, "The device was read back.")
}

/// Refuse what is wrong whatever the device's settings, before even locking
/// or reading them: an absolute value out of range for the model, or a
/// Playback Level it lacks. Steps can't fail; they stop at the ends.
fn check_values(request: &Request, app: &App) -> Result<()> {
    if let Some(Amount::To(db)) = request.gain {
        absolute_gain(app, db)?;
    }
    for (flag, amount) in [
        ("--monitor-mix", request.monitor_mix),
        ("--playback-mix", request.playback_mix),
    ] {
        if let Some(Amount::To(value)) = amount {
            absolute_level(flag, value)?;
        }
    }
    if request.playback_mix.is_some() && !app.device_model.has_playback_mix() {
        bail!(
            "{}",
            refusal(app, "--playback-mix", &DeviceAction::SetMv7PlaybackMix(0))
        );
    }
    Ok(())
}

/// Refuse the run before its first write after mute if the TUI would refuse
/// any part of it: replay the writes in order on a copy of the state just
/// read, asking `offers()` before each, as `write()` will. So `--mode toggle
/// --gain 30` from Manual, or anything with `--gain` under Gain Lock, changes
/// nothing but a `--mute`, which went first so a refusal never leaves the mic
/// live. The exception is the re-read after a `--mode` switch: if it changes
/// what `offers()` allows (the MV6's Playback Level going unread), `write()`
/// refuses a later flag after the earlier ones were written, and the error
/// says which (`Progress`).
fn check_writes(request: &Request, app: &App) -> Result<()> {
    // A copy for the replay to change.
    let mut planned = app.scratch();
    if let Some(choice) = request.mode {
        let mode = mode_after(choice, planned.device_state.mode);
        let action = DeviceAction::SetMode(mode);
        if !planned.offers(&action) {
            bail!("{}", refusal(&planned, "--mode", &action));
        }
        planned.device_state.mode = mode;
    }
    // The values don't matter to offers(), only which control sends them.
    // --mute went before the readback, and is always offered.
    let writes = [
        (request.gain.is_some(), "--gain", DeviceAction::SetGain(0)),
        (
            request.monitor_mix.is_some(),
            "--monitor-mix",
            DeviceAction::SetMonitorMix(0),
        ),
        (
            request.playback_mix.is_some(),
            "--playback-mix",
            DeviceAction::SetMv7PlaybackMix(0),
        ),
    ];
    let switches_to_auto =
        app.device_state.mode == InputMode::Manual && planned.device_state.mode == InputMode::Auto;
    for (asked, flag, action) in writes {
        if asked && !planned.offers(&action) {
            if switches_to_auto && matches!(action, DeviceAction::SetGain(_)) {
                bail!(
                    "{flag}: --mode switches the {} to Auto Level mode, which sets its own gain.",
                    app.device_model.display_name()
                );
            }
            bail!("{}", refusal(&planned, flag, &action));
        }
    }
    Ok(())
}

fn mode_after(choice: ModeChoice, current: InputMode) -> InputMode {
    match (choice, current) {
        (ModeChoice::Auto, _) | (ModeChoice::Toggle, InputMode::Manual) => InputMode::Auto,
        (ModeChoice::Manual, _) | (ModeChoice::Toggle, InputMode::Auto) => InputMode::Manual,
    }
}

/// Why the TUI wouldn't send `action` now, for the flag that asked for it.
fn refusal(app: &App, flag: &str, action: &DeviceAction) -> String {
    let model = app.device_model.display_name();
    let gain = matches!(action, DeviceAction::SetGain(_));
    let playback = matches!(action, DeviceAction::SetMv7PlaybackMix(_));
    if gain && app.device_state.mode == InputMode::Auto {
        format!(
            "{flag}: the {model} is in Auto Level mode, which sets its own gain. Use --mode manual first."
        )
    } else if gain && app.gain_locked() {
        format!("{flag}: Gain Lock is on. Turn it off in the TUI first.")
    } else if playback && !app.device_model.has_playback_mix() {
        format!("{flag}: the {model} has no Playback Level.")
    } else if playback && app.playback_unread() {
        format!(
            "{flag}: the {model} didn't answer the Playback Level read, so it isn't \
             changed (that read is unconfirmed on this model)."
        )
    } else {
        format!("{flag}: not available on the {model} with its current settings.")
    }
}

/// A gain in dB, in tenths on the model's step, refused outside its range.
fn absolute_gain(app: &App, db: f64) -> Result<u16> {
    let model = app.device_model;
    let max = model.max_gain_tenths();
    let tenths = (db * 10.0).round();
    if !(0.0..=f64::from(max)).contains(&tenths) {
        bail!(
            "--gain: {db} dB is outside 0 to {} dB on the {}",
            f64::from(max) / 10.0,
            model.display_name()
        );
    }
    Ok(model.snap_gain_tenths(tenths as u16))
}

/// A 0–100% level, refused unless a whole number in range.
fn absolute_level(flag: &str, value: f64) -> Result<u8> {
    if value.fract() != 0.0 || !(0.0..=100.0).contains(&value) {
        bail!("{flag}: expected 0 to 100, got {value}");
    }
    Ok(value as u8)
}

/// The state after `presses` of → on `focus` (← when negative), made with the
/// TUI's own `adjust_focused()`, so a step is the arrow key's by construction.
fn pressed(app: &App, focus: Focus, presses: i32) -> DeviceState {
    // A copy for the presses to change.
    let mut control = App {
        focus,
        ..app.scratch()
    };
    // Every control's range is crossed well within this many presses.
    for _ in 0..presses.unsigned_abs().min(1000) {
        control.adjust_focused(presses.signum());
    }
    control.device_state
}

/// The Monitor Mix `presses` steps away. Each run reads the device afresh, and
/// the MV7 stores 1% and 2% as 0%, so a step up there goes on to the first
/// level it stores as another one; the TUI keeps 1% and 2% on screen instead.
fn stepped_monitor_mix(app: &App, presses: i32) -> u8 {
    let mix = pressed(app, Focus::MonitorMix, presses).monitor_mix;
    let stored = |mix| app.device_model.monitor_mix_as_stored(mix);
    let current = stored(app.device_state.monitor_mix);
    if presses > 0 {
        (mix..=100)
            .find(|&mix| stored(mix) != current)
            .unwrap_or(mix)
    } else {
        mix
    }
}

/// The JSON `--json` prints: identity and mute, and the settings in the
/// preset format (`PresetSlot`), which leaves out what the model lacks.
fn state_json(app: &App) -> Result<Value> {
    let state = &app.device_state;
    let model = app.device_model;
    let slot = PresetSlot::from_device_state("", state, model);
    let mut settings = serde_json::to_value(&slot)?;
    if let Some(fields) = settings.as_object_mut() {
        // A preset's own label, and how a load reads Monitor Mix: not settings.
        fields.remove("name");
        fields.remove("monitor_mix_is_mic_level");
        // Saved on every model, but only some have one, and the MV6 may
        // not answer its read (#99): then it holds a default, not a value.
        if !model.has_playback_mix() || app.playback_unread() {
            fields.remove("playback_mix");
        }
        // From the tenths: the preset's `f32` would print 24.3 as 24.299999….
        fields.insert(
            "gain_db".to_string(),
            json!(f64::from(state.gain_tenths) / 10.0),
        );
        // The preset file keeps EQ gains in tenths of a dB under `gain_db`;
        // show dB, as the top-level `gain_db` is, so -40 can't read as -40 dB.
        if let (Some(bands), Some(Value::Array(shown))) =
            (slot.eq_bands, fields.get_mut("eq_bands"))
        {
            for (band, shown) in bands.iter().zip(shown) {
                shown["gain_db"] = json!(f64::from(band.gain_db) / 10.0);
            }
        }
    }
    let mut value = json!({
        "model": model.display_name(),
        "muted": state.muted,
        "firmware_version": state.firmware_version,
        "serial": state.display_serial(),
        "settings": settings,
    });
    if model.has_device_rename() {
        value["device_name"] = json!(state.device_name);
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_hid::{FakeDevice, Packet, PacketKind};
    use crate::protocol::DeviceModel;

    const MODELS: [DeviceModel; 6] = [
        DeviceModel::Mvx2u,
        DeviceModel::Mvx2uGen2,
        DeviceModel::Mv6,
        DeviceModel::Mv6Gen2,
        DeviceModel::Mv7,
        DeviceModel::Mv7Plus,
    ];

    /// Run `request` on `fake`, returning the app, the lines it reported and
    /// the packets it sent.
    fn run_on(fake: &FakeDevice, request: &Request) -> (Result<App>, Vec<String>, Vec<Packet>) {
        let start = fake.log_len();
        let mut lines = Vec::new();
        let result = check(request).and_then(|()| {
            let preset = requested_preset(request)?;
            execute(request, preset, fake.open(), &mut |line| {
                lines.push(line.to_string())
            })
        });
        (result, lines, fake.log_since(start))
    }

    /// How many turns at the device `request` takes on `model`'s fake.
    fn turns_for(model: DeviceModel, request: &Request) -> usize {
        let dev = FakeDevice::new(model).open();
        let turns = dev.turns();
        check(request)
            .and_then(|()| execute(request, None, dev, &mut |_| {}))
            .expect("run");
        turns()
    }

    /// Repeated runs climb from 0% on every model, though the MV7 stores 1%
    /// and 2% as 0%, and stop at 100%.
    #[test]
    fn a_monitor_mix_step_up_always_changes_what_is_stored() {
        for model in MODELS {
            let mut app = App {
                device_model: model,
                ..App::default()
            };
            for mix in 0..=100 {
                app.device_state.monitor_mix = mix;
                let stored = model.monitor_mix_as_stored(mix);
                let up = model.monitor_mix_as_stored(stepped_monitor_mix(&app, 1));
                assert!(up > stored || stored == 100, "{model:?}: {mix} → {up}");
            }
            app.device_state.monitor_mix = 1;
            assert_eq!(stepped_monitor_mix(&app, -1), 0, "{model:?}");
        }
    }

    /// A toggle reads and writes in one turn at the device, so a second
    /// toggle (a double press) can't read between them and unmute too.
    /// With a relative step the steps' turn starts inside the toggle's, so
    /// nothing comes between them either: one turn in all.
    #[test]
    fn a_toggle_reads_and_writes_in_one_turn() {
        for model in MODELS {
            assert_eq!(turns_for(model, &mute(MuteAction::Toggle)), 1, "{model:?}");
            let with_gain = |action| Request {
                mute: Some(action),
                gain: Some(Amount::By(1)),
                ..Request::default()
            };
            assert_eq!(
                turns_for(model, &with_gain(MuteAction::Toggle)),
                1,
                "{model:?}"
            );
            // A fixed mute goes first in a turn of its own.
            assert_eq!(turns_for(model, &with_gain(MuteAction::On)), 2, "{model:?}");
        }
    }

    /// A step from the value read (`--mode toggle`, a relative level) reads
    /// and writes in one turn, so a second run (a double press) can't read
    /// between them and step from the same value.
    #[test]
    fn a_step_from_the_reading_reads_and_writes_in_one_turn() {
        for model in MODELS {
            let requests = [
                Request {
                    gain: Some(Amount::By(1)),
                    ..Request::default()
                },
                Request {
                    mode: Some(ModeChoice::Toggle),
                    ..Request::default()
                },
                Request {
                    monitor_mix: Some(Amount::By(-1)),
                    gain: Some(Amount::By(1)),
                    ..Request::default()
                },
            ];
            for request in &requests {
                assert_eq!(turns_for(model, request), 1, "{model:?} {request:?}");
            }
        }
    }

    /// Whether an MV7 line reads: a name alone (`micMute`) or `getBlock N`.
    fn reads_text(line: &str) -> bool {
        !line.contains(' ') || line.starts_with("getBlock ")
    }

    /// The reads among `packets`: binary GETs, and MV7 reading lines.
    fn reads(packets: &[Packet]) -> usize {
        packets
            .iter()
            .filter(|packet| match &packet.kind {
                PacketKind::Get { .. } => true,
                PacketKind::Text { line, .. } => reads_text(line),
                PacketKind::Set { .. } | PacketKind::Confirm | PacketKind::Refused { .. } => false,
            })
            .count()
    }

    /// The writes among `packets`: binary SETs, and every other MV7 line.
    fn writes(packets: &[Packet]) -> usize {
        packets
            .iter()
            .filter(|packet| match &packet.kind {
                PacketKind::Set { .. } => true,
                PacketKind::Text { line, .. } => !reads_text(line),
                PacketKind::Get { .. } | PacketKind::Confirm | PacketKind::Refused { .. } => false,
            })
            .count()
    }

    /// Whether `packets` set mute to `muted` and the device took it.
    fn sent_mute(packets: &[Packet], muted: bool) -> bool {
        let line = format!("micMute {}", if muted { "on" } else { "off" });
        packets.iter().any(|packet| match &packet.kind {
            PacketKind::Set {
                feature,
                value,
                applied,
            } => feature == "MUTE" && *value == json!(muted) && *applied,
            PacketKind::Text { line: sent, .. } => *sent == line,
            PacketKind::Get { .. } | PacketKind::Confirm | PacketKind::Refused { .. } => false,
        })
    }

    fn mute(action: MuteAction) -> Request<'static> {
        Request {
            mute: Some(action),
            ..Request::default()
        }
    }

    fn error_of(result: Result<App>) -> String {
        match result {
            Ok(_) => panic!("expected a refusal"),
            Err(e) => format!("{e:#}"),
        }
    }

    #[test]
    fn json_settings_are_the_preset_format_on_every_model() {
        for model in MODELS {
            let fake = FakeDevice::new(model);
            let request = Request {
                json: true,
                ..Request::default()
            };
            let (result, lines, _) = run_on(&fake, &request);
            let app = result.unwrap_or_else(|e| panic!("{model:?}: {e:#}"));
            assert!(lines.is_empty(), "{model:?}: --json reports no lines");
            let json = state_json(&app).expect("serializes");
            let mut preset =
                serde_json::to_value(PresetSlot::from_device_state("", &app.device_state, model))
                    .expect("serializes");
            // Everything but the EQ gains, which the JSON shows in dB (below).
            let mut settings = json["settings"].clone();
            for value in [&mut preset, &mut settings] {
                value.as_object_mut().map(|fields| {
                    for left_out in ["name", "monitor_mix_is_mic_level", "playback_mix"] {
                        fields.remove(left_out);
                    }
                    fields.remove("eq_bands")
                });
            }
            assert_eq!(settings, preset, "{model:?}");
            let shown = &json["settings"];
            assert!(shown.get("monitor_mix_is_mic_level").is_none(), "{model:?}");
            let has_playback = shown.get("playback_mix").is_some();
            assert_eq!(has_playback, model.has_playback_mix(), "{model:?}");
            assert_eq!(json["model"], json!(model.display_name()));
            assert_eq!(json["muted"], json!(false));
            assert_eq!(json["serial"], json!("FAKE0001"));
            assert_eq!(json.get("device_name").is_some(), model.has_device_rename());
            let has_phantom = json["settings"].get("phantom_power").is_some();
            assert_eq!(has_phantom, model.has_phantom_power(), "{model:?}");
        }
    }

    /// The MV7 stores 1% and 2% as 0%, so that is what a run says it set.
    #[test]
    fn a_monitor_mix_is_reported_as_the_device_stores_it() {
        for model in MODELS {
            let fake = FakeDevice::new(model);
            let request = Request {
                monitor_mix: Some(Amount::To(2.0)),
                json: true,
                ..Request::default()
            };
            let (result, said, _) = run_on(&fake, &request);
            let json = state_json(&result.expect("writes")).expect("serializes");
            let stored = model.monitor_mix_as_stored(2);
            assert_eq!(json["settings"]["monitor_mix"], json!(stored), "{model:?}");
            assert!(
                said.iter()
                    .any(|line| line.contains(&format!("→ {stored}%"))),
                "{model:?}: {said:?}"
            );
            let read = fake.open().get_state().expect("readback").state;
            assert_eq!(read.monitor_mix, stored, "{model:?}");
        }
    }

    #[test]
    fn json_shows_gains_in_db() {
        let mut state = FakeDevice::seed_state(DeviceModel::Mvx2uGen2);
        state.gain_tenths = 243;
        state.eq_bands[0].gain_db = -40;
        state.eq_bands[4].gain_db = 15;
        let fake = FakeDevice::with_state(DeviceModel::Mvx2uGen2, state);
        let request = Request {
            json: true,
            ..Request::default()
        };
        let (result, _, _) = run_on(&fake, &request);
        let json = state_json(&result.expect("reads")).expect("serializes");
        assert_eq!(json["settings"]["gain_db"].to_string(), "24.3");
        let bands = &json["settings"]["eq_bands"];
        assert_eq!(bands[0]["gain_db"], json!(-4.0));
        assert_eq!(bands[4]["gain_db"], json!(1.5));
        assert!(json["settings"].get("eq_bands").is_some());
        let mv7plus = FakeDevice::new(DeviceModel::Mv7Plus);
        let (result, _, _) = run_on(&mv7plus, &request);
        let json = state_json(&result.expect("reads")).expect("serializes");
        assert!(
            json["settings"].get("eq_bands").is_none(),
            "no EQ bands on the MV7+"
        );
    }

    #[test]
    fn mute_on_and_off_send_one_write_and_read_nothing() {
        for model in MODELS {
            for (action, muted, line) in [
                (MuteAction::On, true, "Mute → ON"),
                (MuteAction::Off, false, "Mute → OFF"),
            ] {
                let fake = FakeDevice::new(model);
                let (result, lines, packets) = run_on(&fake, &mute(action));
                let app = result.unwrap_or_else(|e| panic!("{model:?}: {e:#}"));
                assert_eq!(app.device_state.muted, muted, "{model:?}");
                assert_eq!(lines, [line], "{model:?}: the output --mute always printed");
                assert_eq!(reads(&packets), 0, "{model:?}: {packets:?}");
                assert_eq!(writes(&packets), 1, "{model:?}: {packets:?}");
            }
        }
    }

    #[test]
    fn toggle_and_status_read_the_mute_state_alone() {
        for model in MODELS {
            let fake = FakeDevice::new(model);
            fake.set_muted_on_device(true);
            let (result, lines, packets) = run_on(&fake, &mute(MuteAction::Status));
            result.unwrap_or_else(|e| panic!("{model:?}: {e:#}"));
            assert_eq!(lines, ["on"], "{model:?}");
            assert_eq!(reads(&packets), 1, "{model:?}: {packets:?}");
            assert_eq!(writes(&packets), 0, "{model:?}");

            let (result, lines, packets) = run_on(&fake, &mute(MuteAction::Toggle));
            let app = result.unwrap_or_else(|e| panic!("{model:?}: {e:#}"));
            assert!(!app.device_state.muted, "{model:?}");
            assert_eq!(lines, ["Mute → OFF"], "{model:?}");
            assert_eq!(reads(&packets), 1, "{model:?}: {packets:?}");
            assert_eq!(writes(&packets), 1, "{model:?}");
        }
    }

    #[test]
    fn an_unusable_mute_read_falls_back_to_the_full_readback() {
        for model in MODELS {
            let fake = FakeDevice::new(model);
            fake.set_muted_on_device(true);
            fake.faults_mut(|faults| faults.refuse = 1);
            let (result, lines, packets) = run_on(&fake, &mute(MuteAction::Status));
            result.unwrap_or_else(|e| panic!("{model:?}: {e:#}"));
            assert_eq!(lines, ["on"], "{model:?}");
            assert!(reads(&packets) > 1, "{model:?}: the full readback answers");
        }
    }

    #[test]
    fn writes_go_where_the_tui_would_send_them() {
        for model in MODELS {
            let fake = FakeDevice::new(model);
            let request = Request {
                mode: Some(ModeChoice::Manual),
                gain: Some(Amount::To(30.0)),
                monitor_mix: Some(Amount::To(40.0)),
                ..Request::default()
            };
            let (result, lines, _) = run_on(&fake, &request);
            let app = result.unwrap_or_else(|e| panic!("{model:?}: {e:#}"));
            assert_eq!(app.device_state.gain_tenths, model.snap_gain_tenths(300));
            assert_eq!(app.device_state.monitor_mix, 40);
            assert_eq!(lines.len(), 3, "{model:?}: one line per write: {lines:?}");

            let fake = FakeDevice::new(model);
            let request = Request {
                playback_mix: Some(Amount::To(40.0)),
                ..Request::default()
            };
            let (result, _, packets) = run_on(&fake, &request);
            if model.has_playback_mix() {
                result.unwrap_or_else(|e| panic!("{model:?}: {e:#}"));
            } else {
                let err = error_of(result);
                assert!(err.contains("has no Playback Level"), "{model:?}: {err}");
                assert_eq!(writes(&packets), 0, "{model:?}");
            }
        }
    }

    #[test]
    fn gain_is_refused_where_the_tui_hides_it() {
        let gain = Request {
            gain: Some(Amount::By(1)),
            ..Request::default()
        };
        let auto = DeviceState {
            mode: InputMode::Auto,
            ..FakeDevice::seed_state(DeviceModel::Mv7Plus)
        };
        let fake = FakeDevice::with_state(DeviceModel::Mv7Plus, auto);
        let (result, _, packets) = run_on(&fake, &gain);
        assert!(error_of(result).contains("Auto Level mode"));
        assert_eq!(writes(&packets), 0);

        let locked = DeviceState {
            mv6_gain_locked: true,
            ..FakeDevice::seed_state(DeviceModel::Mv6Gen2)
        };
        let fake = FakeDevice::with_state(DeviceModel::Mv6Gen2, locked);
        let (result, _, packets) = run_on(&fake, &gain);
        assert!(error_of(result).contains("Gain Lock is on"));
        assert_eq!(writes(&packets), 0);

        // --mode manual first, as the error says, in one run.
        let auto = DeviceState {
            mode: InputMode::Auto,
            ..FakeDevice::seed_state(DeviceModel::Mv7Plus)
        };
        let fake = FakeDevice::with_state(DeviceModel::Mv7Plus, auto);
        let both = Request {
            mode: Some(ModeChoice::Manual),
            ..gain
        };
        let (result, _, _) = run_on(&fake, &both);
        let app = result.expect("mode goes first");
        assert_eq!(app.device_state.gain_tenths, 250);
    }

    #[test]
    fn steps_follow_the_arrow_keys_and_stop_at_the_ends() {
        let app = |model, gain_tenths| App {
            device_model: model,
            device_state: DeviceState {
                gain_tenths,
                ..DeviceState::default()
            },
            ..App::default()
        };
        let gain_tenths = |app: &App, amount| match amount {
            Amount::To(db) => absolute_gain(app, db),
            Amount::By(presses) => Ok(pressed(app, Focus::Gain, presses).gain_tenths),
        };
        let level = |_: &str, current, amount| match amount {
            Amount::To(value) => absolute_level("--monitor-mix", value),
            Amount::By(presses) => {
                let app = App {
                    device_state: DeviceState {
                        monitor_mix: current,
                        ..DeviceState::default()
                    },
                    ..App::default()
                };
                Ok(pressed(&app, Focus::MonitorMix, presses).monitor_mix)
            }
        };
        assert_eq!(
            gain_tenths(&app(DeviceModel::Mv7, 240), Amount::By(1)).unwrap(),
            255
        );
        assert_eq!(
            gain_tenths(&app(DeviceModel::Mv7Plus, 240), Amount::By(-2)).unwrap(),
            220
        );
        assert_eq!(
            gain_tenths(&app(DeviceModel::Mvx2u, 590), Amount::By(5)).unwrap(),
            600
        );
        assert_eq!(
            gain_tenths(&app(DeviceModel::Mv6, 10), Amount::By(-5)).unwrap(),
            0
        );
        assert!(gain_tenths(&app(DeviceModel::Mv6, 0), Amount::To(37.0)).is_err());
        assert!(gain_tenths(&app(DeviceModel::Mv6, 0), Amount::To(-0.5)).is_err());

        assert_eq!(level("--monitor-mix", 98, Amount::By(5)).unwrap(), 100);
        assert_eq!(level("--monitor-mix", 3, Amount::By(-5)).unwrap(), 0);
        assert!(level("--monitor-mix", 0, Amount::To(40.5)).is_err());
        assert!(level("--monitor-mix", 0, Amount::To(101.0)).is_err());
    }

    #[test]
    fn amounts_parse_as_values_or_steps() {
        let parsed = |text| parse_amount(text).ok();
        assert_eq!(parsed("24"), Some(Amount::To(24.0)));
        assert_eq!(parsed("19.5"), Some(Amount::To(19.5)));
        assert_eq!(parsed("+2"), Some(Amount::By(2)));
        assert_eq!(parsed("-1"), Some(Amount::By(-1)));
        for bad in [
            "", "+", "loud", "+1.5", "+-3", "++3", "NaN", "inf", "--json",
        ] {
            assert!(parse_amount(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn mode_toggle_switches_to_the_other_mode() {
        for model in MODELS {
            let fake = FakeDevice::new(model);
            let toggle = Request {
                mode: Some(ModeChoice::Toggle),
                ..Request::default()
            };
            // The fake starts in Manual; the second toggle finds it in Auto.
            for expected in [InputMode::Auto, InputMode::Manual] {
                let (result, _, _) = run_on(&fake, &toggle);
                let app = result.unwrap_or_else(|e| panic!("{model:?} to {expected:?}: {e:#}"));
                assert_eq!(app.device_state.mode, expected, "{model:?}");
            }
        }
    }

    #[test]
    fn mute_status_asks_one_thing() {
        let request = Request {
            mute: Some(MuteAction::Status),
            json: true,
            ..Request::default()
        };
        let err = check(&request).unwrap_err().to_string();
        assert!(err.contains("can't be combined"), "{err}");
    }

    #[test]
    fn a_refusal_known_from_the_readback_sends_only_the_mute() {
        // Gain Lock is read before any other write. The mute went first, as
        // refusing it would leave the mic live, and the error says so.
        let locked = DeviceState {
            mv6_gain_locked: true,
            ..FakeDevice::seed_state(DeviceModel::Mv6Gen2)
        };
        let fake = FakeDevice::with_state(DeviceModel::Mv6Gen2, locked);
        let request = Request {
            mute: Some(MuteAction::On),
            gain: Some(Amount::To(30.0)),
            ..Request::default()
        };
        let (result, lines, packets) = run_on(&fake, &request);
        let err = error_of(result);
        assert!(err.contains("Gain Lock"), "{err}");
        assert!(
            err.ends_with("Applied before it: --mute. Not sent: --gain."),
            "{err}"
        );
        assert_eq!(lines, ["Mute → ON"]);
        assert_eq!(writes(&packets), 1);
        assert!(sent_mute(&packets, true));

        // From Manual, toggling to Auto would leave no gain to set.
        for mode in [ModeChoice::Toggle, ModeChoice::Auto] {
            let fake = FakeDevice::new(DeviceModel::Mv6);
            let request = Request {
                mode: Some(mode),
                gain: Some(Amount::By(1)),
                ..Request::default()
            };
            let (result, lines, packets) = run_on(&fake, &request);
            assert!(error_of(result).contains("Auto Level mode"), "{mode:?}");
            assert!(lines.is_empty(), "{mode:?}: {lines:?}");
            assert_eq!(writes(&packets), 0, "{mode:?}");
        }
    }

    #[test]
    fn a_value_known_wrong_is_refused_before_anything_is_sent() {
        for (model, request, expected) in [
            (
                DeviceModel::Mv7Plus,
                Request {
                    mode: Some(ModeChoice::Toggle),
                    gain: Some(Amount::To(50.0)),
                    ..Request::default()
                },
                "outside 0 to",
            ),
            (
                DeviceModel::Mv6Gen2,
                Request {
                    mode: Some(ModeChoice::Toggle),
                    monitor_mix: Some(Amount::To(40.5)),
                    ..Request::default()
                },
                "expected 0 to 100",
            ),
            (
                DeviceModel::Mvx2u,
                Request {
                    gain: Some(Amount::To(30.0)),
                    playback_mix: Some(Amount::To(40.0)),
                    ..Request::default()
                },
                "has no Playback Level",
            ),
            (
                DeviceModel::Mvx2u,
                Request {
                    gain: Some(Amount::By(1)),
                    playback_mix: Some(Amount::To(40.0)),
                    ..Request::default()
                },
                "has no Playback Level",
            ),
            (
                DeviceModel::Mv7,
                Request {
                    gain: Some(Amount::By(1)),
                    playback_mix: Some(Amount::To(40.0)),
                    ..Request::default()
                },
                "has no Playback Level",
            ),
        ] {
            let fake = FakeDevice::new(model);
            // Held by another shurectl: the refusal still comes back at once,
            // without waiting on or taking the device's lock.
            fake.hold_elsewhere(true).expect("hold lock");
            let dev = fake.open();
            let turns = dev.turns();
            let mut lines = Vec::new();
            let result = execute(&request, None, dev, &mut |line| {
                lines.push(line.to_string())
            });
            let err = error_of(result);
            assert!(err.contains(expected), "{model:?}: {err}");
            assert!(lines.is_empty(), "{model:?}: {lines:?}");
            assert_eq!(turns(), 0, "{model:?}: lock not taken");
            assert_eq!(fake.log_len(), 0, "{model:?}: not even a readback");
        }
    }

    #[test]
    fn failures_leave_out_the_tuis_advice() {
        let unread = format!("Device error: timeout. {}", crate::STATE_UNREAD_HINT);
        let mute = format!(
            "Device error: timeout. {} {}",
            crate::MUTE_UNKNOWN_NOTE,
            crate::STATE_UNREAD_HINT
        );
        let gone = format!("Device error: gone — {}", crate::RECONNECT_HINT);
        let read_back = format!("Device error: timeout. {}", crate::READ_BACK_NOTE);
        assert_eq!(
            without_tui_hints(&read_back),
            "Device error: timeout. The device was read back."
        );
        assert_eq!(
            without_tui_hints(&unread),
            "Device error: timeout. The device's settings couldn't be read back."
        );
        assert_eq!(
            without_tui_hints(&mute),
            "Device error: timeout. The mute state is unknown. \
             The device's settings couldn't be read back."
        );
        assert_eq!(
            without_tui_hints(&gone),
            "Device error: gone — the device disconnected."
        );
        let busy = crate::busy_status(&format!("not sent, {}", crate::BUSY_MUTE_OFF));
        assert_eq!(
            without_tui_hints(&busy),
            format!(
                "{}: not sent. Try again once the other shurectl is done.",
                crate::device::Busy
            )
        );
        let landed = format!("Mode → Manual{} busy.", crate::LANDED_MUTE_HINT);
        assert_eq!(without_tui_hints(&landed), "Mode → Manual. busy.");
        for message in [unread, mute, gone, busy, landed] {
            let plain = without_tui_hints(&message);
            assert!(
                !plain.to_lowercase().contains("press r") && !plain.contains("shown"),
                "{plain}"
            );
        }
    }

    #[test]
    fn a_gain_step_after_a_mode_switch_starts_from_a_fresh_read() {
        let auto = DeviceState {
            mode: InputMode::Auto,
            ..FakeDevice::seed_state(DeviceModel::Mv7Plus)
        };
        let fake = FakeDevice::with_state(DeviceModel::Mv7Plus, auto);
        let request = Request {
            mode: Some(ModeChoice::Manual),
            gain: Some(Amount::By(1)),
            ..Request::default()
        };
        let (result, _, packets) = run_on(&fake, &request);
        result.expect("mode, then gain");
        let is_set = |packet: &Packet| matches!(packet.kind, PacketKind::Set { .. });
        let mode_set = packets.iter().position(is_set).expect("the mode SET");
        let gain_set = packets.iter().rposition(is_set).expect("the gain SET");
        assert!(mode_set < gain_set);
        assert!(
            reads(&packets[mode_set..gain_set]) > 1,
            "a readback between the two: {packets:?}"
        );
    }

    #[test]
    fn a_value_the_device_already_has_is_not_sent() {
        // The MV7 answers [Failed] to a write that changes nothing.
        for model in MODELS {
            let fake = FakeDevice::new(model);
            let request = Request {
                mode: Some(ModeChoice::Manual),
                gain: Some(Amount::To(24.0)),
                monitor_mix: Some(Amount::By(-5)),
                ..Request::default()
            };
            let (result, lines, packets) = run_on(&fake, &request);
            result.unwrap_or_else(|e| panic!("{model:?}: {e:#}"));
            assert_eq!(writes(&packets), 0, "{model:?}: {packets:?}");
            assert_eq!(
                lines.len(),
                3,
                "{model:?}: each still says where it is: {lines:?}"
            );
        }
    }

    #[test]
    fn a_failed_mute_that_was_read_back_says_where_it_is() {
        // The MV7 answers [Failed] to the SET and to its check, then the
        // re-read works: the mute didn't land, and the error says so.
        let fake = FakeDevice::new(DeviceModel::Mv7);
        fake.faults_mut(|faults| faults.refuse = 2);
        let (result, lines, _) = run_on(&fake, &mute(MuteAction::On));
        let err = error_of(result);
        assert!(
            err.ends_with("The device was read back. Mute is OFF."),
            "{err}"
        );
        assert!(lines.is_empty());
    }

    #[test]
    fn a_rejected_mute_after_readback_ends_the_sentence_before_mute_state() {
        // The mute read fails so --mute toggle falls back to a full readback,
        // then the MV7 rejects the SET (check confirms unchanged): no period
        // from recover_from_failure(), so write() adds one before Mute is ON/OFF.
        for (start_muted, cmd, expected_state) in
            [(false, "micMute on", "OFF"), (true, "micMute off", "ON")]
        {
            let fake = FakeDevice::new(DeviceModel::Mv7);
            fake.set_muted_on_device(start_muted);
            fake.faults_mut(|faults| {
                faults.refuse = 1;
                faults.refuse_writes = 1;
            });
            let (result, lines, _) = run_on(&fake, &mute(MuteAction::Toggle));
            let err = error_of(result);
            assert_eq!(
                err,
                format!("Device error: The MV7 rejected \"{cmd}\". Mute is {expected_state}.")
            );
            assert!(lines.is_empty());
        }
    }

    /// A mute sent before any read that the MV7 refuses: nothing failed to be
    /// read back, and the mute is as it was.
    #[test]
    fn a_rejected_mute_before_any_read_says_it_is_unchanged() {
        for (muted, action, line) in [
            (false, MuteAction::On, "micMute on"),
            (true, MuteAction::Off, "micMute off"),
        ] {
            let fake = FakeDevice::new(DeviceModel::Mv7);
            fake.set_muted_on_device(muted);
            fake.faults_mut(|faults| faults.refuse_writes = 1);
            let (result, lines, _) = run_on(&fake, &mute(action));
            assert_eq!(
                error_of(result),
                format!("Device error: The MV7 rejected \"{line}\". Mute is unchanged.")
            );
            assert!(lines.is_empty());
        }
    }

    /// An unmute the readback doesn't show yet is never reported as Muted, nor
    /// is a mute: Muted only when the write and the readback both say so.
    #[test]
    fn muted_is_reported_only_when_the_readback_agrees() {
        for model in MODELS.into_iter().filter(|m| *m != DeviceModel::Mv7) {
            for (action, muted) in [(MuteAction::Off, true), (MuteAction::On, false)] {
                let fake = FakeDevice::new(model);
                fake.set_muted_on_device(muted);
                fake.faults_mut(|faults| faults.ignores_mute = true);
                let request = Request {
                    mute: Some(action),
                    monitor_mix: Some(Amount::To(40.0)),
                    ..Request::default()
                };
                let app = run_on(&fake, &request).0.expect("went through");
                assert!(!app.device_state.muted, "{model:?}");
            }
        }
    }

    /// A mode switch that unmutes the mic gets the mute sent again, whatever
    /// else fails around it, or the error doesn't claim the mute.
    #[test]
    fn a_mute_undone_by_a_mode_switch_is_sent_again() {
        let request = Request {
            mute: Some(MuteAction::On),
            mode: Some(ModeChoice::Toggle),
            ..Request::default()
        };
        let mut resent_after_a_failure = false;
        for model in MODELS {
            for refuse_after in (0..90).map(Some).chain([None]) {
                let fake = FakeDevice::new(model);
                fake.faults_mut(|faults| {
                    faults.mode_unmutes = true;
                    faults.refuse_after = refuse_after;
                });
                let (result, _, _) = run_on(&fake, &request);
                // One still to come isn't for this read.
                fake.faults_mut(|faults| *faults = Default::default());
                let muted = fake.open().read_mute().ok().flatten() == Some(true);
                match result {
                    Ok(app) => assert!(
                        muted && app.device_state.muted,
                        "{model:?} {refuse_after:?}"
                    ),
                    Err(e) => {
                        let e = format!("{e:#}");
                        resent_after_a_failure |= e.contains("--mute was sent again");
                        let claims = e.contains("sent again")
                            || e.contains("before it: --mute.")
                            || e.contains("before it: --mute,");
                        assert!(muted || !claims, "{model:?} {refuse_after:?}: {e}");
                    }
                }
            }
        }
        assert!(resent_after_a_failure);
    }

    /// The JSON after a preset that switched the mode shows the mute the device
    /// has then, not the one read before the load.
    #[test]
    fn a_presets_json_shows_a_mute_its_mode_switch_undid() {
        let request = Request {
            preset: Some(1),
            json: true,
            ..Request::default()
        };
        for model in MODELS {
            let fake = FakeDevice::new(model);
            fake.set_muted_on_device(true);
            fake.faults_mut(|faults| faults.mode_unmutes = true);
            let auto = DeviceState {
                mode: InputMode::Auto,
                ..FakeDevice::seed_state(model)
            };
            let slot = PresetSlot::from_device_state("P", &auto, model);
            let app =
                execute(&request, Some((0, slot)), fake.open(), &mut |_| {}).expect("went through");
            assert_eq!(app.device_state.mode, InputMode::Auto, "{model:?}");
            assert!(!app.device_state.muted, "{model:?}");
        }
    }

    /// A gain refused because `--mode` switches to Auto Level says so, rather
    /// than that the device is in it already.
    #[test]
    fn a_gain_with_a_switch_to_auto_is_refused_for_that_switch() {
        for model in MODELS {
            for mode in [ModeChoice::Auto, ModeChoice::Toggle] {
                let request = Request {
                    mode: Some(mode),
                    gain: Some(Amount::To(20.0)),
                    ..Request::default()
                };
                let (result, _, packets) = run_on(&FakeDevice::new(model), &request);
                assert_eq!(
                    error_of(result),
                    format!(
                        "--gain: --mode switches the {} to Auto Level mode, which sets its own gain.",
                        model.display_name()
                    )
                );
                assert_eq!(writes(&packets), 0, "{model:?}");
            }
        }
    }

    /// A toggle whose mute read fell back to a full readback reads again after
    /// the mute, so a step starts from, and `--json` prints, a fresh state.
    #[test]
    fn a_toggle_that_read_everything_reads_again_after_the_mute() {
        for model in MODELS {
            let fake = FakeDevice::new(model);
            fake.faults_mut(|faults| faults.refuse = 1);
            let request = Request {
                mute: Some(MuteAction::Toggle),
                gain: Some(Amount::By(1)),
                ..Request::default()
            };
            let (result, _, packets) = run_on(&fake, &request);
            result.expect("went through");
            let sent = packets
                .iter()
                .position(|packet| sent_mute(std::slice::from_ref(packet), true))
                .expect("muted");
            assert!(reads(&packets[sent..]) > 5, "{model:?}");
        }
    }

    /// A first readback the device answered but not usably names the firmware
    /// it read and says to update it (#224: an MV6 Gen 2 whose Target Level
    /// went unanswered, with nothing else to say which firmware it had).
    #[test]
    fn a_failed_first_readback_names_the_firmware_and_says_to_update_it() {
        let fake = FakeDevice::new(DeviceModel::Mv6Gen2);
        fake.faults_mut(|faults| {
            faults.refused_get = Some("AUTO_GAIN".into());
            faults.firmware_version = Some("1.0.0.5".into());
        });
        let mode = Request {
            mode: Some(ModeChoice::Auto),
            ..Request::default()
        };
        let json = Request {
            json: true,
            ..Request::default()
        };
        for request in [mode, json] {
            let (result, _, packets) = run_on(&fake, &request);
            let err = error_of(result);
            assert!(err.starts_with("Could not read device state: "), "{err}");
            assert!(err.contains("Target Level"), "{err}");
            assert!(
                err.ends_with(
                    ", on firmware 1.0.0.5. If the MOTIV app offers a firmware update, \
                     install it, then try again"
                ),
                "{err}"
            );
            assert_eq!(writes(&packets), 0, "{request:?}");
        }
    }

    #[test]
    fn an_mv6_that_doesnt_answer_its_playback_level_isnt_sent_one() {
        let fake = FakeDevice::new(DeviceModel::Mv6);
        fake.faults_mut(|faults| faults.refused_get = Some("PLAYBACK_LEVEL".into()));
        let json = Request {
            json: true,
            ..Request::default()
        };
        let (result, _, _) = run_on(&fake, &json);
        let shown = state_json(&result.expect("the rest reads")).expect("serializes");
        assert!(shown["settings"].get("playback_mix").is_none(), "{shown}");
        assert!(shown["settings"].get("monitor_mix").is_some());

        for amount in [Amount::To(40.0), Amount::By(5)] {
            let request = Request {
                playback_mix: Some(amount),
                ..Request::default()
            };
            let (result, _, packets) = run_on(&fake, &request);
            let err = error_of(result);
            assert!(
                err.contains("didn't answer the Playback Level read"),
                "{err}"
            );
            assert_eq!(writes(&packets), 0, "{amount:?}");
        }

        // Answered, it works as on the other models.
        fake.faults_mut(|faults| faults.refused_get = None);
        let request = Request {
            playback_mix: Some(Amount::To(40.0)),
            ..Request::default()
        };
        let (result, _, _) = run_on(&fake, &request);
        assert_eq!(result.expect("written").device_state.playback_mix, 40);
    }

    #[test]
    fn a_playback_level_unread_after_a_re_read_is_refused_with_its_reason() {
        // As when the re-read after --mode goes without it: check_writes()
        // passed, so write() is the one to refuse.
        let mut app = App {
            device_model: DeviceModel::Mv6,
            unread_gets: vec![crate::protocol::cmd_get_mv7_playback_mix(0)],
            ..App::default()
        };
        let action = DeviceAction::SetMv7PlaybackMix(40);
        let err = write(
            &mut app,
            &mut None,
            "--playback-mix",
            action,
            |_| {},
            &mut |_| {},
        )
        .expect_err("refused")
        .to_string();
        assert!(
            err.contains("didn't answer the Playback Level read"),
            "{err}"
        );
    }

    /// An error partway through a run says what landed and what wasn't sent;
    /// the failing flag's own message says how far it got.
    #[test]
    fn a_failure_partway_names_what_landed_and_what_was_not_sent() {
        let request = Request {
            mute: Some(MuteAction::On),
            mode: Some(ModeChoice::Toggle),
            gain: Some(Amount::By(1)),
            playback_mix: Some(Amount::To(40.0)),
            ..Request::default()
        };
        let mut progress = Progress::new(&request);
        progress.applied.extend(["--mute", "--mode"]);
        let err = progress.fail(&["--gain"], anyhow!("Device error: no reply"));
        assert_eq!(
            err.to_string(),
            "Device error: no reply. Applied before it: --mute, --mode. Not sent: --playback-mix."
        );
        // A mute sent again after a failed switch: both steps failed.
        let resent = Progress::new(&request);
        let err = resent.fail(&["--mode", "--mute"], anyhow!("Device error: no reply"));
        assert_eq!(
            err.to_string(),
            "Device error: no reply. Not sent: --gain, --playback-mix."
        );
        // A mute sent again after the failed switch went after it.
        let mut resent = Progress::new(&request);
        resent.applied.push("--mute");
        resent.mute_resent = true;
        let err = resent.fail(&["--mode"], anyhow!("Device error: no reply"));
        assert_eq!(
            err.to_string(),
            "Device error: no reply. --mute was sent again after it. \
             Not sent: --gain, --playback-mix."
        );
        let alone = Progress::new(&mute(MuteAction::On));
        let err = alone.fail(&["--mute"], anyhow!("Device error: no reply"));
        assert_eq!(err.to_string(), "Device error: no reply");
    }

    /// A value out of range next to `--mute` is refused after the mute went
    /// out, never instead of it, and without taking a second lock for steps.
    #[test]
    fn a_bad_value_beside_mute_still_mutes() {
        let fake = FakeDevice::new(DeviceModel::Mv7Plus);
        let request = Request {
            mute: Some(MuteAction::On),
            gain: Some(Amount::To(99.0)),
            ..Request::default()
        };
        let (result, lines, packets) = run_on(&fake, &request);
        let err = error_of(result);
        assert!(
            err.ends_with("Applied before it: --mute. Not sent: --gain."),
            "{err}"
        );
        assert_eq!(lines, ["Mute → ON"]);
        assert!(sent_mute(&packets, true));
        assert_eq!(writes(&packets), 1);

        for action in [MuteAction::On, MuteAction::Toggle] {
            let fake = FakeDevice::new(DeviceModel::Mv7Plus);
            let request = Request {
                mute: Some(action),
                mode: Some(ModeChoice::Toggle),
                gain: Some(Amount::To(99.0)),
                ..Request::default()
            };
            let dev = fake.open();
            let turns = dev.turns();
            let mut lines = Vec::new();
            let result = execute(&request, None, dev, &mut |line| {
                // Any mute turn is released before lines are printed.
                fake.hold_elsewhere(true)
                    .expect("lock released before reporting");
                fake.hold_elsewhere(false).expect("release lock");
                lines.push(line.to_string());
            });
            let err = error_of(result);
            assert!(err.contains("outside 0 to"), "{action:?}: {err}");
            assert!(
                err.ends_with("Applied before it: --mute. Not sent: --mode, --gain."),
                "{action:?}: {err}"
            );
            assert_eq!(lines, ["Mute → ON"], "{action:?}");
            assert_eq!(turns(), 1, "{action:?}: no turn taken for --mode toggle");
            let packets = fake.log_since(0);
            assert!(sent_mute(&packets, true), "{action:?}");
            assert_eq!(writes(&packets), 1, "{action:?}");
        }
    }

    /// A failed readback never keeps a `--mute` combined with other flags
    /// from going out: it is a fixed write and goes first (AGENTS.md, Mute).
    #[test]
    fn a_combined_mute_is_sent_when_the_readback_fails() {
        for (action, muted) in [(MuteAction::On, true), (MuteAction::Off, false)] {
            for model in MODELS {
                let start = DeviceState {
                    muted: !muted,
                    ..FakeDevice::seed_state(model)
                };
                let fake = FakeDevice::with_state(model, start);
                let feature = match model {
                    DeviceModel::Mv7 => {
                        fake.faults_mut(|faults| faults.unanswered_line = Some("inputGain".into()));
                        "inputGain"
                    }
                    DeviceModel::Mvx2u
                    | DeviceModel::Mvx2uGen2
                    | DeviceModel::Mv6
                    | DeviceModel::Mv6Gen2
                    | DeviceModel::Mv7Plus => {
                        fake.faults_mut(|faults| faults.refused_get = Some("GAIN".into()));
                        "GAIN"
                    }
                };
                let request = Request {
                    mute: Some(action),
                    gain: Some(Amount::To(30.0)),
                    ..Request::default()
                };
                let (result, lines, packets) = run_on(&fake, &request);
                let err = error_of(result);
                assert!(
                    err.contains("Could not read device state"),
                    "{model:?}: {err}"
                );
                assert!(
                    err.ends_with("Applied before it: --mute. Not sent: --gain."),
                    "{model:?} ({feature} unanswered): {err}"
                );
                assert_eq!(lines.len(), 1, "{model:?}: {lines:?}");
                assert!(sent_mute(&packets, muted), "{model:?}: {packets:?}");
            }
        }
    }
}
