//! shurectl — Interactive TUI configurator for Shure USB audio interfaces and microphones
//!
//! Supports:
//!   - Shure MVX2U Gen 1 (XLR-to-USB audio interface)
//!   - Shure MVX2U Gen 2 (XLR-to-USB interface with updated DSP)
//!   - Shure MV6          (USB gaming microphone)
//!   - Shure MV6 Gen 2    (USB gaming microphone, Gen 2)
//!   - Shure MV7          (USB/XLR dynamic microphone, original)
//!   - Shure MV7+         (USB/XLR dynamic microphone)
//!
//! Usage:
//!   shurectl                   # Connect to device, launch TUI; waits for one
//!   shurectl --demo            # Demo MVX2U (default model) without a device
//!   shurectl --demo mv6        # Demo MV6 without a device
//!   shurectl --demo mvx2u-gen2 # Demo MVX2U Gen 2 without a device
//!   shurectl --demo mv6-gen2   # Demo MV6 Gen 2 without a device
//!   shurectl --demo mv7        # Demo MV7 without a device
//!   shurectl --demo mv7plus    # Demo MV7+ without a device
//!   shurectl --list            # List detected devices and exit
//!   shurectl --device SERIAL   # Open a specific device by serial or HID path
//!   shurectl --mute            # Toggle mute (no TUI)
//!   shurectl --mute on         # Mute (no TUI)
//!   shurectl --mute off        # Unmute (no TUI)
//!   shurectl --mute status     # Print on/off (no TUI)
//!   shurectl --preset 1        # Load preset slot 1 (no TUI)
//!   shurectl --mode toggle     # Switch Auto Level / Manual (no TUI)
//!   shurectl --gain +1         # Gain one step up; or a value in dB (no TUI)
//!   shurectl --monitor-mix 40  # Monitor Mix or Mic Level, 0-100 or +N/-N (no TUI)
//!   shurectl --playback-mix 40 # Playback Level, 0-100 or +N/-N (no TUI)
//!   shurectl --json            # Print the state as JSON (no TUI)

mod app;
mod cli;
mod device;
#[cfg(any(test, feature = "qa"))]
#[cfg_attr(not(feature = "qa"), allow(dead_code))]
mod fake_hid;
mod firmware;
mod gain_check;
#[cfg(any(test, feature = "qa"))]
#[cfg_attr(not(feature = "qa"), allow(dead_code))]
mod harness;
mod meter;
mod mouse;
mod picker;
mod presets;
mod protocol;
mod ui;

use std::io;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use clap::{CommandFactory, Parser};
use crossterm::{
    cursor::Show,
    event::{
        self, DisableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers,
        MouseButton, MouseEvent, MouseEventKind,
    },
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::{Terminal, backend::CrosstermBackend, layout::Position};

use app::{App, DeviceAction, STATE_UNREAD_HINT, WAITING_FOR_DEVICE};
use cli::{Amount, ModeChoice, MuteAction};
use device::{Live, ShureDevice};
use meter::{Meter, MeterInput, MeterNews, PeakWindow};
use presets::{PresetProblem, PresetSlot, apply_preset_to_state};
use protocol::{DeviceModel, InputMode, format_gain};

#[derive(Parser)]
#[command(
    name = "shurectl",
    version,
    about = "shurectl — TUI configurator for Shure USB audio interfaces and microphones"
)]
struct Cli {
    /// Run in demo mode without a real device.
    /// Optionally specify which device model to simulate: mvx2u (default), mvx2u-gen2, mv6,
    /// mv6-gen2, mv7, mv7plus.
    #[arg(long, short, num_args = 0..=1, default_missing_value = "mvx2u", value_name = "MODEL")]
    demo: Option<String>,

    /// List connected Shure devices and exit
    #[arg(long, short, conflicts_with = "demo")]
    list: bool,

    /// Open a specific device by its HID path or its serial, as --list shows
    /// them. Without this flag, the only detected device is opened; with
    /// several, the TUI asks which, and the other commands need this flag;
    /// with none, the TUI waits for one to be plugged in.
    /// A path can change when the device is replugged; a serial doesn't.
    #[arg(long, short = 'D', value_name = "PATH_OR_SERIAL", conflicts_with_all = ["list", "demo"])]
    device: Option<String>,

    /// Set or read the mute state without launching the TUI; toggle when no
    /// action is given. With other options, the mute is sent first, even when
    /// one of them is then refused.
    #[arg(long, short = 'm', num_args = 0..=1, default_missing_value = "toggle", value_name = "ACTION",
          value_enum, ignore_case = true,
          conflicts_with_all = ["list", "demo"])]
    mute: Option<MuteAction>,

    /// Load a saved preset slot (1-4) onto the device without launching the TUI.
    #[arg(long, short = 'p', value_name = "SLOT",
          conflicts_with_all = ["mute", "mode", "gain", "monitor_mix", "playback_mix", "list", "demo"],
          value_parser = clap::value_parser!(u8).range(1..=presets::PRESET_COUNT as i64))]
    preset: Option<u8>,

    /// Print the device's settings as one line of JSON and exit: the model,
    /// mute, firmware and serial, and the settings as a preset saves them.
    /// With other options, print it after their changes.
    #[arg(long, conflicts_with_all = ["list", "demo"])]
    json: bool,

    /// Switch input mode without launching the TUI: auto, manual or toggle.
    #[arg(long, value_enum, ignore_case = true, value_name = "MODE",
          conflicts_with_all = ["list", "demo"])]
    mode: Option<ModeChoice>,

    /// Set the gain in dB without launching the TUI (Manual mode, Gain Lock
    /// off), or move it +N/-N steps, as the arrow keys do.
    #[arg(long, value_name = "DB_OR_STEPS", allow_hyphen_values = true,
          value_parser = cli::parse_amount, conflicts_with_all = ["list", "demo"])]
    gain: Option<Amount>,

    /// Set Monitor Mix (the Mic Level on models with a Playback Level), 0-100,
    /// or move it +N/-N, without launching the TUI.
    #[arg(long, value_name = "PERCENT_OR_STEPS", allow_hyphen_values = true,
          value_parser = cli::parse_amount, conflicts_with_all = ["list", "demo"])]
    monitor_mix: Option<Amount>,

    /// Set the Playback Level, 0-100, or move it +N/-N, without launching the
    /// TUI. On models with a Playback Level.
    #[arg(long, value_name = "PERCENT_OR_STEPS", allow_hyphen_values = true,
          value_parser = cli::parse_amount, conflicts_with_all = ["list", "demo"])]
    playback_mix: Option<Amount>,

    /// Maintainers only: drive the app headlessly with JSON lines on stdin and
    /// stdout, for tests/e2e.rs and agent QA. Needs --demo MODEL or
    /// --fake-device MODEL; never opens real hardware.
    #[cfg(feature = "qa")]
    #[arg(long, conflicts_with_all = ["device", "list", "mute", "preset", "json", "mode", "gain",
                                      "monitor_mix", "playback_mix"])]
    qa: bool,

    /// With --qa: run against a fake device of this model, which logs every
    /// packet it receives.
    #[cfg(feature = "qa")]
    #[arg(long, value_name = "MODEL", requires = "qa", conflicts_with = "demo")]
    fake_device: Option<String>,
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    #[cfg(feature = "qa")]
    if cli.qa {
        let (model, fake) = match (&cli.demo, &cli.fake_device) {
            (Some(model), None) => (model, false),
            (None, Some(model)) => (model, true),
            _ => anyhow::bail!("--qa needs --demo MODEL or --fake-device MODEL"),
        };
        return harness::run_qa(parse_demo_model(model)?, fake);
    }

    let one_shot = cli::Request {
        device: cli.device.as_deref(),
        json: cli.json,
        mute: cli.mute,
        preset: cli.preset,
        mode: cli.mode,
        gain: cli.gain,
        monitor_mix: cli.monitor_mix,
        playback_mix: cli.playback_mix,
    };
    if one_shot.is_one_shot() {
        if let Err(e) = cli::check(&one_shot) {
            Cli::command()
                .error(clap::error::ErrorKind::ArgumentConflict, e)
                .exit();
        }
        return cli::run(&one_shot);
    }

    if cli.list {
        let devs = list_devices_or_exit();
        if devs.is_empty() {
            cli::outln!("No supported Shure devices found.");
            #[cfg(target_os = "linux")]
            cli::outln!("Check that the device is plugged in and the udev rule is installed.");
            #[cfg(not(target_os = "linux"))]
            cli::outln!("Check that the device is plugged in and accessible.");
        } else {
            cli::outln!("Found {} Shure device(s):", devs.len());
            for d in devs {
                // Show the factory serial (printed on the device) when we can read
                // it; fall back to the USB descriptor serial if the device can't be
                // opened or doesn't report one. This briefly opens each device.
                // A busy device waits a second, not 5 (`exclusive_for_labels()`).
                let printed = device::ShureDevice::open_path(&d.path)
                    .map(|dev| {
                        dev.exclusive_for_labels()
                            .and_then(|_turn| dev.read_factory_serial())
                    })
                    .unwrap_or(Ok(None));
                let busy = printed.is_err();
                let serial = printed.ok().flatten().unwrap_or(d.serial);
                cli::outln!(
                    "  {} | {} | S/N: {}",
                    d.path,
                    d.model.display_name(),
                    serial
                );
                // Only Busy is an error: say why the serial is the USB one.
                if busy {
                    cli::outln!("    {}, so this is its USB serial.", device::Busy);
                }
                if d.not_genuine {
                    cli::outln!("    {}.", device::NOT_GENUINE);
                    cli::outln!("    {}", device::NOT_GENUINE_WHY.join(" "));
                }
            }
        }
        return Ok(());
    }

    // Read before the device picker can enter the TUI, since a bad preset file
    // is reported on stderr.
    let (presets, preset_problems) = presets::load_all_presets();
    // Entered early only for the device picker; startup warnings print first otherwise.
    let mut tui = None;
    // The last key pressed in the picker, and when: it may still be held.
    let mut picker_key = None;
    let (mut device, device_model) = if let Some(ref model_str) = cli.demo {
        let model = match parse_demo_model(model_str) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("Error: {e}");
                std::process::exit(1);
            }
        };
        (None, model)
    } else {
        let found = if cli.device.is_none() {
            list_devices_or_exit()
        } else {
            Vec::new()
        };
        // A device refused as not genuine doesn't make the user choose.
        let openable: Vec<_> = found.iter().filter(|found| !found.not_genuine).collect();
        let open_result = if let Some(ref selector) = cli.device {
            ShureDevice::open_selected(selector)
        } else if let [only] = openable.as_slice() {
            ShureDevice::open_path(&only.path)
        } else {
            // Several to choose from, or none yet: the picker waits for one.
            // A device refused as not genuine is listed there, with why.
            let tui = tui.insert(Tui::enter()?);
            match pick_device(&mut tui.terminal, found)? {
                Some((device, last_key)) => {
                    picker_key = last_key;
                    Ok(device)
                }
                None => return Ok(()),
            }
        };
        // No fallback to demo mode: it showed an MVX2U whatever the user had
        // and hid this error behind the TUI. No TUI is up here: the picker
        // reports a failed open itself.
        match open_result {
            Ok(d) => {
                let model = d.model;
                (Some(d), model)
            }
            Err(e) => {
                eprintln!("Error: {e:#}");
                std::process::exit(1);
            }
        }
    };
    // Only `--demo` runs without a device.
    let demo_mode = device.is_none();

    let mut app = App {
        demo_mode,
        device_model,
        ..App::default()
    };

    load_initial_state(&mut app, device.as_ref());

    app.presets = presets;
    app.preset_problems = preset_problems;

    let mut tui = match tui {
        Some(tui) => {
            if drop_queued_input(&mut picker_key)? {
                return Ok(());
            }
            tui
        }
        None => Tui::enter()?,
    };

    // Not on a device whose first readback found it gone: its input is gone
    // too, and the default input may be another mic. A reconnect starts it.
    // After `Tui::enter()`, whose error the silenced stderr could swallow.
    let mut meter = (!demo_mode && app.device_connected)
        .then(|| start_device_meter(&mut app, device.as_ref(), None));

    let latest_firmware =
        (!demo_mode && firmware::is_compared(device_model)).then(firmware::spawn_check);
    let result = run_event_loop(
        &mut tui.terminal,
        &mut app,
        &mut device,
        &mut meter,
        latest_firmware,
        picker_key,
    );

    drop(tui);

    // Only a failed terminal ends the loop with an error; device errors show in
    // the status bar. Exits 1 like the startup failures.
    if let Err(e) = result {
        eprintln!("Error: {e:#}");
        std::process::exit(1);
    }

    Ok(())
}

/// The terminal in raw mode on the alternate screen with clicks captured,
/// put back when dropped.
struct Tui {
    terminal: Terminal<CrosstermBackend<io::Stdout>>,
    // Dropped after `terminal`, as the fields are declared.
    _cleanup: TerminalCleanup,
}

impl Tui {
    fn enter() -> Result<Self> {
        install_terminal_restore_hook();
        enable_raw_mode()?;
        let cleanup = TerminalCleanup;
        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen, EnableClickCapture)?;
        Ok(Self {
            terminal: Terminal::new(CrosstermBackend::new(stdout))?,
            _cleanup: cleanup,
        })
    }
}

/// The supported devices connected, or exit with why they can't be listed.
/// Startup only, before the TUI is entered.
fn list_devices_or_exit() -> Vec<device::DeviceInfo> {
    device::list_devices().unwrap_or_else(|e| {
        eprintln!("Error: {e:#}");
        std::process::exit(1);
    })
}

/// Show the device picker until a device opens, or `None` when the user
/// quits. Nothing is written: listing reads each device's serial and name,
/// as `--list` does, and a device that won't open says why and stays listed.
/// While none that can be opened is listed, the OS device list is checked every
/// `PRESENCE_POLL_INTERVAL`, with no HID traffic, and a device found there
/// is read one poll later, giving it time to boot as a reconnect does
/// (`poll_step()`). The only device found then opens by itself. Returned with
/// the device: the last key pressed here and when, as it may still be held,
/// also when the device opened by itself.
fn pick_device(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    found: Vec<device::DeviceInfo>,
) -> Result<Option<(ShureDevice, Option<KeyPress>)>> {
    let mut picker = picker::Picker::new(Vec::new());
    if !found.is_empty() {
        scan_into(terminal, &mut picker, found)?;
    }
    let mut last_poll = Instant::now();
    let mut seen_last_poll = false;
    let mut last_key = None;
    loop {
        let mut rows = Vec::new();
        let mut fits = true;
        terminal.draw(|f| {
            fits = ui::fits(f.area());
            rows = ui::draw_picker(f, &picker);
        })?;
        // Also with only a device refused as not genuine listed, so a
        // genuine one plugged in instead still opens by itself.
        let waiting = picker.is_waiting();
        let next_poll =
            (last_poll + PRESENCE_POLL_INTERVAL).saturating_duration_since(Instant::now());
        // Polled when due even while events keep arriving, such as mouse
        // motion on Windows, as `run_event_loop()` does.
        if waiting && next_poll.is_zero() {
            last_poll = Instant::now();
            // A failed enumeration says nothing about the device: say why,
            // and leave the boot wait as it was.
            match device::list_devices() {
                Ok(found) => {
                    // Only a device that can be opened gets the boot wait.
                    let present = found.iter().any(|found| !found.not_genuine);
                    let step = poll_step(false, present, seen_last_poll);
                    seen_last_poll = present;
                    if step == PollStep::Reconnect {
                        scan_into(terminal, &mut picker, found)?;
                        if let Some(device) = open_only_device(terminal, &mut picker)? {
                            return Ok(Some((device, last_key)));
                        }
                        continue;
                    }
                    // Refused devices are listed from the OS list alone, so
                    // one plugged in or unplugged shows at this poll. While
                    // waiting, only a failed enumeration shows an error; this
                    // one worked, so go back to the count or "Waiting for…".
                    let refused: Vec<_> = found
                        .into_iter()
                        .filter(|found| found.not_genuine)
                        .collect();
                    let listed = picker.rows.iter().map(|row| row.path.as_str());
                    if picker.status_is_error
                        || !listed.eq(refused.iter().map(|found| found.path.as_str()))
                    {
                        picker.set_rows(picker_rows(refused));
                    }
                }
                Err(e) => picker.set_err(one_line(&e)),
            }
            continue;
        }
        if waiting && !event::poll(next_poll)? {
            continue;
        }
        let event = event::read()?;
        if let Event::Key(key) = event
            && key.kind == KeyEventKind::Press
        {
            last_key = Some((key.code, Instant::now()));
        }
        let command = match event {
            // Below the minimum size only the notice shows, so keys only quit.
            Event::Key(key) if key.kind == KeyEventKind::Press && !fits => {
                is_quit_key(key.code, key.modifiers).then_some(picker::Command::Quit)
            }
            Event::Key(key) if key.kind == KeyEventKind::Press => {
                picker.handle_key(key.code, key.modifiers)
            }
            Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column,
                row,
                ..
            }) => rows
                .iter()
                .find(|(_, area)| area.contains(Position::new(column, row)))
                .and_then(|(index, _)| picker.click(*index)),
            Event::Key(_)
            | Event::Mouse(_)
            | Event::Resize(_, _)
            | Event::FocusGained
            | Event::FocusLost
            | Event::Paste(_) => None,
        };
        match command {
            Some(picker::Command::Open(index)) => {
                if let Some(device) = open_picked(terminal, &mut picker, index)? {
                    return Ok(Some((device, last_key)));
                }
            }
            Some(picker::Command::Rescan) => {
                match device::list_devices() {
                    Ok(found) => scan_into(terminal, &mut picker, found)?,
                    Err(e) => picker.set_err(one_line(&e)),
                }
                // A device plugged in after this scan still gets its boot poll.
                seen_last_poll = false;
                if waiting && let Some(device) = open_only_device(terminal, &mut picker)? {
                    return Ok(Some((device, last_key)));
                }
            }
            Some(picker::Command::Quit) => return Ok(None),
            None => {}
        }
    }
}

/// Drop the input that came while the picker's device was opened and read: it
/// was meant for the picker, not the screen that replaces it. Returns whether a
/// quit key was among it, which still quits. Repeats still to come from a key
/// that is held are ignored later (`LoopState::picker_key`), so a key first
/// pressed during the wait becomes the one that may be held.
fn drop_queued_input(picker_key: &mut Option<KeyPress>) -> Result<bool> {
    let mut quit = false;
    while event::poll(Duration::ZERO)? {
        if let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
        {
            quit |= is_quit_key(key.code, key.modifiers);
            if picker_key.is_none_or(|(code, _)| code != key.code) {
                *picker_key = Some((key.code, Instant::now()));
            }
        }
    }
    Ok(drop_input_behind_a_resize() || quit)
}

/// Drop keys crossterm left in the terminal, and say whether `q` or Ctrl+C was
/// among them. When a resize and a key wait together, crossterm 0.29 returns
/// the resize and forgets the key until another comes (`try_read()` in its
/// `unix/mio.rs`), and then both would act on the main screen.
#[cfg(unix)]
fn drop_input_behind_a_resize() -> bool {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    const CTRL_C: u8 = 0x03;

    // Opened anew, so only this handle doesn't block.
    let Ok(mut terminal) = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open("/dev/tty")
    else {
        return false;
    };
    let mut quit = false;
    let mut bytes = [0; 1024];
    while let Ok(n @ 1..) = terminal.read(&mut bytes) {
        quit |= bytes[..n]
            .iter()
            .any(|byte| matches!(byte, b'q' | b'Q' | &CTRL_C));
    }
    quit
}

/// Only crossterm's Unix event source forgets keys.
#[cfg(not(unix))]
fn drop_input_behind_a_resize() -> bool {
    false
}

/// Open the only device a scan from an empty picker found, as a single device
/// opens at startup; `None` when there were several, or it didn't open.
fn open_only_device(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    picker: &mut picker::Picker,
) -> Result<Option<ShureDevice>> {
    match picker.only_device() {
        Some(index) => open_picked(terminal, picker, index),
        None => Ok(None),
    }
}

/// Open the picker's row `index`, or say in its status bar why it didn't.
/// "Opening …" stays on screen while the device's settings are read, which
/// can take a few seconds.
fn open_picked(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    picker: &mut picker::Picker,
    index: usize,
) -> Result<Option<ShureDevice>> {
    let row = &picker.rows[index];
    if row.not_genuine {
        picker.set_err(device::NOT_GENUINE);
        return Ok(None);
    }
    // Two of one model are told apart by name or serial.
    let which = row
        .name
        .as_deref()
        .or(row.serial.as_deref())
        .map(|which| format!(" ({which})"))
        .unwrap_or_default();
    let opening = format!("Opening {}{which}…", row.model.display_name());
    draw_in_progress(terminal, picker, opening)?;
    match ShureDevice::open_path(&picker.rows[index].path) {
        Ok(device) => Ok(Some(device)),
        Err(e) => {
            picker.set_err(open_failed_status(&e));
            Ok(None)
        }
    }
}

/// Say in the picker what runs next, before it blocks the loop: over a reason
/// the selected row shows (`Picker::set_in_progress()`).
fn draw_in_progress<B>(
    terminal: &mut Terminal<B>,
    picker: &mut picker::Picker,
    message: String,
) -> Result<()>
where
    B: ratatui::backend::Backend,
    B::Error: std::error::Error + Send + Sync + 'static,
{
    picker.set_in_progress(message);
    terminal.draw(|f| {
        ui::draw_picker(f, picker);
    })?;
    Ok(())
}

/// Fill `picker` with the devices `found`, saying it is looking while it
/// opens and reads each one, which takes a timeout per device that doesn't
/// answer.
fn scan_into<B>(
    terminal: &mut Terminal<B>,
    picker: &mut picker::Picker,
    found: Vec<device::DeviceInfo>,
) -> Result<()>
where
    B: ratatui::backend::Backend,
    B::Error: std::error::Error + Send + Sync + 'static,
{
    draw_in_progress(terminal, picker, "Looking for Shure devices…".to_string())?;
    picker.set_rows(picker_rows(found));
    Ok(())
}

/// The devices `found`, labelled with their printed serials and names, each
/// read by opening the device once, as `--list` does.
fn picker_rows(found: Vec<device::DeviceInfo>) -> Vec<picker::PickerRow> {
    found
        .into_iter()
        .map(|found| {
            let usb_serial = (found.serial != device::UNKNOWN_SERIAL).then_some(found.serial);
            let opened = if found.not_genuine {
                Err(device::NOT_GENUINE.to_string())
            } else {
                ShureDevice::open_path(&found.path).map_err(|e| open_failed_status(&e))
            };
            match opened {
                Ok(dev) => {
                    // One short turn for both labels (`exclusive_for_labels()`),
                    // so a busy device holds the scan up for a second, not 10;
                    // inside it neither read waits, nor fails as busy.
                    let (busy, serial, name) = match dev.exclusive_for_labels() {
                        Ok(_turn) => (
                            false,
                            dev.read_factory_serial().ok().flatten(),
                            dev.read_device_name().ok().flatten(),
                        ),
                        Err(_) => (true, None, None),
                    };
                    picker::PickerRow {
                        busy,
                        serial: serial.or(usb_serial),
                        name,
                        problem: None,
                        not_genuine: false,
                        path: found.path,
                        model: found.model,
                    }
                }
                Err(problem) => picker::PickerRow {
                    serial: usb_serial,
                    name: None,
                    problem: Some(problem),
                    not_genuine: found.not_genuine,
                    busy: false,
                    path: found.path,
                    model: found.model,
                },
            }
        })
        .collect()
}

/// An error's lines joined into one, for a status bar.
fn one_line(e: &anyhow::Error) -> String {
    e.to_string()
        .lines()
        .map(|line| line.trim_end_matches('.'))
        .collect::<Vec<_>>()
        .join(". ")
}

/// Why the picker couldn't open a device, its cause before the rest so that
/// it shows on an 80-column status bar.
fn open_failed_status(e: &anyhow::Error) -> String {
    // Unplugged while listed: `open_path()`'s `--list` doesn't help here.
    if e.downcast_ref::<device::NotListed>().is_some() {
        return "It's no longer connected. Press r to rescan.".to_string();
    }
    const PREFIX: &str = "Can't open: ";
    let full = one_line(e);
    let cause = short_cause(&full, STATUS_FIT - PREFIX.len());
    match full.split_once(" Hint:") {
        Some((_, hint)) => format!("{PREFIX}{cause}. Hint:{hint}."),
        None => format!("{PREFIX}{cause}."),
    }
}

/// The cause in `full`, `open_hid()`'s error on one line, without its access
/// hint. Too long for `room` ("Cannot open device: hidapi error: Failed to
/// open a device with path '…': Permission denied"), only its last part,
/// which says why.
fn short_cause(full: &str, room: usize) -> &str {
    let cause = full
        .split(" Hint:")
        .next()
        .unwrap_or(full)
        .trim_end_matches('.');
    // Its closing period included: room for one more character than it has.
    if cause.chars().count() < room {
        cause
    } else {
        cause.rsplit(": ").next().unwrap_or(cause)
    }
}

/// Read the device's state into `app` at startup, or say it is demo mode.
/// Also the live poll's read once a device that was busy at startup is free.
fn load_initial_state(app: &mut App, device: Option<&ShureDevice>) {
    if let Some(dev) = device {
        match reload_state(app, dev) {
            Ok(skipped) => {
                let read = format!("Connected to {} — state loaded.", dev.model.display_name());
                set_read_status(app, &read, &skipped);
            }
            Err(e) => {
                mark_never_read(app, &dev.serial_number, &e);
                if app.waiting_for_device {
                    app.set_ok(WAITING_FOR_DEVICE);
                } else if is_disconnect(&e) {
                    // Gone, `r` can't help: it reconnects once plugged back in.
                    mark_disconnected(app, dev.model, lost_hint(Some(dev)));
                } else {
                    app.set_err(never_read_status(app, &e));
                }
            }
        }
    } else {
        // The header names the model; this fits 80 columns with the hint.
        app.set_ok("Demo mode — nothing is sent to a device.");
    }
}

/// Restore the terminal before a panic message prints. Release builds abort on
/// panic, so without this the terminal stays in raw mode on the alternate
/// screen with the cursor hidden, and the message is lost with that screen.
fn install_terminal_restore_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Nothing useful to do if restoring fails while already panicking.
        drop(TerminalCleanup);
        default_hook(info);
    }));
}

/// Parse a `--demo` model string into a `DeviceModel`.
/// Accepts case-insensitive variants of the supported model names.
fn parse_demo_model(s: &str) -> Result<DeviceModel> {
    match s.to_ascii_lowercase().replace('_', "-").as_str() {
        "mvx2u" => Ok(DeviceModel::Mvx2u),
        "mvx2u-gen2" | "mvx2ugen2" => Ok(DeviceModel::Mvx2uGen2),
        "mv6" => Ok(DeviceModel::Mv6),
        "mv6-gen2" | "mv6gen2" => Ok(DeviceModel::Mv6Gen2),
        "mv7" => Ok(DeviceModel::Mv7),
        "mv7plus" | "mv7+" => Ok(DeviceModel::Mv7Plus),
        other => {
            anyhow::bail!(
                "unknown demo model \"{other}\". Valid options: mvx2u, mvx2u-gen2, mv6, mv6-gen2, mv7, mv7plus"
            )
        }
    }
}

/// Mouse reporting for clicks and the wheel only. crossterm's `EnableMouseCapture`
/// also turns on any-motion tracking (`?1003h`), so every pointer move woke the
/// event loop for a full redraw. Nothing here uses motion or dragging.
/// `DisableMouseCapture` still turns everything off on exit.
struct EnableClickCapture;

impl crossterm::Command for EnableClickCapture {
    fn write_ansi(&self, f: &mut impl std::fmt::Write) -> std::fmt::Result {
        // Normal tracking (press, release, wheel), with SGR coordinates so
        // columns past 223 still report correctly.
        f.write_str("\x1b[?1000h\x1b[?1006h")
    }

    #[cfg(windows)]
    fn execute_winapi(&self) -> io::Result<()> {
        crossterm::Command::execute_winapi(&crossterm::event::EnableMouseCapture)
    }

    #[cfg(windows)]
    fn is_ansi_code_supported(&self) -> bool {
        crossterm::Command::is_ansi_code_supported(&crossterm::event::EnableMouseCapture)
    }
}

/// Longest a wheel adjustment waits for more wheel events before it is sent.
/// A trackpad flick sends dozens of events, each of which would otherwise be a
/// blocking HID write that makes the device lag behind the gesture.
const SCROLL_FLUSH_INTERVAL: Duration = Duration::from_millis(50);

/// An Enter on a Factory Reset or preset load prompt confirms only when it
/// stands alone: none within this long before it, and none within
/// `ENTER_ALONE_AFTER` after. Without the kitty protocol a held key's repeats
/// arrive as presses, so a held Enter would open a prompt and confirm it unread.
/// The first repeat comes after a longer pause (often half a second), so only
/// the next one, about 30 ms later, tells it from a press.
const ENTER_ALONE_BEFORE: Duration = Duration::from_millis(300);
const ENTER_ALONE_AFTER: Duration = Duration::from_millis(150);

/// The longest a held key waits before its first repeat: a second on Windows'
/// slowest setting, less on most desktops.
const FIRST_REPEAT_MAX: Duration = Duration::from_secs(1);

/// Restore the terminal on normal exit, startup errors, and unwinding.
struct TerminalCleanup;

impl Drop for TerminalCleanup {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(
            io::stdout(),
            DisableMouseCapture,
            LeaveAlternateScreen,
            Show
        );
    }
}

/// Start the level meter on `dev`'s own input, or on the system default input
/// when that isn't found, after stopping `previous` and forgetting its readings.
/// Keep the returned `Meter` while metering; `show_meter_news()` says how the
/// start went.
fn start_device_meter(app: &mut App, dev: Option<&ShureDevice>, previous: Option<Meter>) -> Meter {
    clear_peak_window(app);
    app.meter_unavailable = false;
    app.meter_input = None;
    Meter::spawn(
        previous,
        Arc::clone(&app.peak_window),
        dev.map(|dev| dev.serial_number.clone())
            .filter(|serial| serial != device::UNKNOWN_SERIAL),
        dev.and_then(|dev| {
            // A failed listing says nothing about a second one.
            let connected = device::list_devices().unwrap_or_default();
            distinct_product(&connected, dev.model, dev.product.clone())
        }),
    )
}

/// `product` if it names one device's input: with a second of this `model`
/// connected it may name that one's, whose levels would pass for this one's.
fn distinct_product(
    connected: &[device::DeviceInfo],
    model: DeviceModel,
    product: Option<String>,
) -> Option<String> {
    let of_model = connected.iter().filter(|found| found.model == model);
    product.filter(|_| of_model.count() < 2)
}

const METER_STALLED: &str = "Meter unavailable: no audio in 3 s. r tries again.";

/// Show how a meter start went, once its thread says.
fn show_meter_news(app: &mut App, news: MeterNews) {
    let problem = match news {
        MeterNews::Started(input) => {
            // A gain check started before the input was known.
            if let Some(gain_check::GainCheck::Listening(listening)) = &mut app.gain_check {
                listening.own_input = !matches!(input, MeterInput::Default);
            }
            app.meter_unavailable = false;
            app.meter_input = Some(input);
            // Late, but it started: that error is over.
            // What the status said before it (`add_status()`) still holds.
            if let Some(before) = app.status_message.strip_suffix(METER_STALLED) {
                match before.trim_end() {
                    "" => app.set_ok("Level meter started."),
                    before => app.set_err(before.to_string()),
                }
            }
            return;
        }
        MeterNews::Failed(e) => format!("Meter unavailable: {e}"),
        MeterNews::Stalled => METER_STALLED.to_string(),
    };
    app.meter_unavailable = true;
    // It would hear nothing, and hold back the restart `r` asks for.
    if app.gain_check_listening().is_some() {
        app.gain_check = None;
        app.add_status(&format!("Gain check stopped. {problem}"), true);
    } else {
        app.add_status(&problem, true);
    }
}

/// Forget buffered meter readings so a stopped meter shows `---` at once
/// instead of holding the old input's last peak for up to 3 s. A new window,
/// as the old stream may still push into the old one until it has stopped.
fn clear_peak_window(app: &mut App) {
    app.peak_window = Arc::new(Mutex::new(PeakWindow::new()));
}

fn run_event_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
    device: &mut Option<ShureDevice>,
    meter: &mut Option<Meter>,
    latest_firmware: Option<mpsc::Receiver<firmware::LatestFirmware>>,
    picker_key: Option<KeyPress>,
) -> Result<()> {
    let tick_rate = Duration::from_millis(100);
    let mut last_tick = Instant::now();
    let mut loop_state = LoopState::new(Instant::now());
    // Its repeats may have queued up while the device was opened and read.
    loop_state.picker_key = picker_key.map(|(code, pressed)| HeldKey {
        code,
        until: (pressed + FIRST_REPEAT_MAX).max(Instant::now() + ENTER_ALONE_BEFORE),
    });

    loop {
        if let Some(latest) = latest_firmware
            .as_ref()
            .and_then(|receiver| receiver.try_recv().ok())
        {
            app.latest_firmware = Some(latest);
        }
        if let Some(news) = meter.as_mut().and_then(|meter| meter.poll(Instant::now())) {
            show_meter_news(app, news);
        }
        let mut hits = mouse::HitMap::default();
        let mut fits = true;
        terminal.draw(|f| {
            fits = ui::fits(f.area());
            hits = ui::draw(f, app);
        })?;

        let timeout = if loop_state.pending_scroll.is_some() {
            Duration::ZERO
        } else {
            tick_rate
                .checked_sub(last_tick.elapsed())
                .unwrap_or_default()
        };
        let timeout = loop_state.confirm_due.map_or(timeout, |due| {
            timeout.min(due.saturating_duration_since(Instant::now()))
        });

        let event = if event::poll(timeout)? {
            Some(event::read()?)
        } else {
            None
        };
        loop_state.more_queued = event.is_some() && event::poll(Duration::ZERO)?;
        let was_connected = app.device_connected;
        let busy_since = Instant::now();
        step(app, device, &hits, fits, event, busy_since, &mut loop_state);
        // The device's input leaves with it. Stop listening, so the meter shows
        // no reading rather than whatever input the system moves the stream to.
        if was_connected && !app.device_connected {
            // `step()` cleared its readings.
            *meter = None;
        }
        // A device back from lost has its input back too, however it came back.
        if !was_connected && app.device_connected {
            app.meter_restart_pending = true;
        }
        // A new handle may be a replugged device, whose input comes back as a
        // new one; `r` asks again when the meter isn't on the device's own
        // input. The new meter waits, half a second at most, for the old
        // stream to stop. A device shown as lost gets no stream: the next
        // reconnect asks again. While a gain check listens, the restart waits
        // for it to end, so one check never hears two inputs or a gap.
        if app.meter_restart_pending && app.gain_check_listening().is_none() && !app.demo_mode {
            app.meter_restart_pending = false;
            let previous = meter.take();
            app.meter_input = None;
            if app.device_connected {
                *meter = Some(start_device_meter(app, device.as_ref(), previous));
            }
        }

        if last_tick.elapsed() >= tick_rate {
            last_tick = Instant::now();
        }

        if event::poll(Duration::ZERO)? {
            loop_state.input_waited(busy_since.elapsed());
        }

        if app.should_quit {
            break;
        }
    }

    Ok(())
}

/// Event-loop state carried between `step()` calls.
struct LoopState {
    last_presence_poll: Instant,
    last_live_poll: Instant,
    seen_back: bool,
    pending_scroll: Option<PendingScroll>,
    /// Whether another event is already waiting behind the one `step()` gets:
    /// a held arrow key's repeats, when a write takes longer than they do to come.
    more_queued: bool,
    /// The last key pressed in the picker, while it may still be held.
    picker_key: Option<HeldKey>,
    /// When the last Enter was pressed.
    last_enter: Option<Instant>,
    /// When the Enter pressed on a prompt confirms it, if no key comes first
    /// (`ENTER_ALONE_AFTER`).
    confirm_due: Option<Instant>,
}

impl LoopState {
    /// An Enter pressed on a prompt, where `last_enter` still holds the one
    /// before it. One close to another is a held key, and confirms nothing.
    fn enter_on_prompt(&mut self, now: Instant) {
        let held = self.confirm_due.is_some()
            || self
                .last_enter
                .is_some_and(|last| now.duration_since(last) < ENTER_ALONE_BEFORE);
        self.confirm_due = (!held).then(|| now + ENTER_ALONE_AFTER);
    }

    /// Whether `event` only repeats a key held since the picker. It was meant
    /// for the picker, and would switch Mode here.
    fn held_from_picker(&mut self, event: &Event, now: Instant) -> bool {
        let Event::Key(key) = event else {
            return false;
        };
        if key.kind != KeyEventKind::Press {
            return false;
        }
        self.picker_key = self
            .picker_key
            .take()
            .filter(|held| held.code == key.code && now < held.until)
            .map(|held| HeldKey {
                until: now + ENTER_ALONE_BEFORE,
                ..held
            });
        self.picker_key.is_some()
    }

    /// Input came while the loop was busy for `took`, on a slow read or write.
    /// Nothing says when, so that time doesn't count towards a pause: a held
    /// key's repeats would look like new presses.
    fn input_waited(&mut self, took: Duration) {
        if let Some(held) = &mut self.picker_key {
            held.until += took;
        }
        if let Some(last) = &mut self.last_enter {
            *last += took;
        }
    }
}

/// A key and when it was pressed.
type KeyPress = (KeyCode, Instant);

/// A key that may still be held: its next press before `until` is a repeat.
struct HeldKey {
    code: KeyCode,
    until: Instant,
}

/// A wheel adjustment not written yet, or a held arrow key's on a level. Both
/// carry absolute values, so the newest one of a burst on one control
/// supersedes the rest.
struct PendingScroll {
    focus: app::Focus,
    action: DeviceAction,
    /// When the burst began.
    started: Instant,
    /// The state before the burst's first tick, put back if its write fails
    /// and compared in `flush_scroll()` to skip a burst that changed nothing.
    before: protocol::DeviceState,
}

/// Write the pending wheel adjustment, if any changed the state from before the
/// burst.
fn flush_scroll(
    app: &mut App,
    device: &mut Option<ShureDevice>,
    loop_state: &mut LoopState,
    now: Instant,
) {
    if let Some(pending) = loop_state.pending_scroll.take()
        && app.device_state != pending.before
    {
        send_from_tui(
            app,
            device,
            pending.action,
            Some(pending.before),
            now,
            loop_state,
        );
    }
}

/// A level the TUI stepped from the value shown, by arrow, wheel or click.
#[derive(Clone, Copy)]
enum Step {
    Gain(u16),
    /// Monitor Mix, or the Mic Level.
    MonitorMix(u8),
    PlaybackMix(u8),
}

impl Step {
    fn of(action: &DeviceAction) -> Option<Step> {
        if let DeviceAction::SetGain(gain_tenths) = action {
            return Some(Step::Gain(*gain_tenths));
        }
        if let DeviceAction::SetMonitorMix(mix) = action {
            return Some(Step::MonitorMix(*mix));
        }
        if let DeviceAction::SetMv7PlaybackMix(mix) = action {
            return Some(Step::PlaybackMix(*mix));
        }
        None
    }
}

/// Run the live poll against `base`, the state shown before `step`, and say
/// whether the step may go out: not when the device changed what the poll
/// shows since, mute aside (the status names it), is gone, or gave the value stepped no
/// answer, so a step from the shown one could jump it. When it may, the step
/// is put on top of what the poll read, such as a gain moving in Auto Level,
/// and the state as read is returned, for a failed write to put back.
fn read_before_step(
    app: &mut App,
    device: &Option<ShureDevice>,
    base: &protocol::DeviceState,
    step: Step,
) -> Option<protocol::DeviceState> {
    app.device_state = base.clone();
    let live = poll_live(app, device);
    let model = app.device_model;
    // Mute can't make a level jump: after a press of the mic's mute button
    // the step still goes out, its status in place of the poll's, and the
    // Mute control shows the press.
    let steps_from = |state: &protocol::DeviceState| ShownLive {
        muted: false,
        ..shown_live(model, state)
    };
    if !app.device_connected || steps_from(&app.device_state) != steps_from(base) {
        return None;
    }
    let read = live.is_some_and(|live| match step {
        Step::Gain(_) => live.gain_tenths.is_some(),
        Step::MonitorMix(_) => live.monitor_mix.is_some(),
        // The MV6's Playback Level isn't polled (#99): there is nothing to check.
        Step::PlaybackMix(_) => live.playback_mix.is_some() || !model.polls_playback_mix(),
    });
    if !read {
        match reread_stepped(app, device, base, step) {
            Some(changed) if changed => return None,
            Some(_) => {}
            // Gone, the status already says it reconnects.
            None if !app.device_connected => return None,
            None => {
                app.set_err(
                    "Couldn't read the device before this step, so it wasn't sent. Press again.",
                );
                return None;
            }
        }
    }
    // What a failed write puts back: the device's values as just read.
    let polled = app.device_state.clone();
    let state = &mut app.device_state;
    match step {
        Step::Gain(gain_tenths) => state.gain_tenths = gain_tenths,
        Step::MonitorMix(mix) => state.monitor_mix = mix,
        Step::PlaybackMix(mix) => state.playback_mix = mix,
    }
    Some(polled)
}

/// On the MV7, read the value `step` changes again, waiting up to
/// `MV7_STEP_REREAD` (500 ms), before a step the live poll couldn't check is
/// refused: the poll gives each line only 200 ms. `Some(true)` when the device has another
/// value (shown, and named in the status), `Some(false)` when it has the one
/// shown, `None` without an answer, and always on the other models.
fn reread_stepped(
    app: &mut App,
    device: &Option<ShureDevice>,
    base: &protocol::DeviceState,
    step: Step,
) -> Option<bool> {
    let dev = device.as_ref()?;
    let model = app.device_model;
    match step {
        Step::Gain(_) => {
            let gain_tenths = answered(app, dev.reread_mv7_gain(device::MV7_STEP_REREAD))?;
            if gain_tenths == base.gain_tenths {
                return Some(false);
            }
            app.device_state.gain_tenths = gain_tenths;
            app.set_ok(format!(
                "{} (changed on the device)",
                gain_line(gain_tenths)
            ));
            Some(true)
        }
        Step::MonitorMix(_) => {
            let mix = answered(app, dev.reread_mv7_monitor_mix(device::MV7_STEP_REREAD))?;
            if model.monitor_mix_as_stored(mix) == model.monitor_mix_as_stored(base.monitor_mix) {
                return Some(false);
            }
            app.device_state.monitor_mix = mix;
            app.set_ok(format!(
                "{} (changed on the device)",
                monitor_mix_line(model, mix)
            ));
            Some(true)
        }
        Step::PlaybackMix(_) => None,
    }
}

/// The value a re-read before a step got, if any. A lost device is marked
/// disconnected, so the status says it reconnects, not to press again.
fn answered<T>(app: &mut App, read: Result<Option<T>>) -> Option<T> {
    match read {
        Ok(value) => value,
        Err(e) => {
            if is_disconnect(&e) {
                mark_disconnected(app, app.device_model, LOST_HINT);
            }
            None
        }
    }
}

/// What the live poll announces when it changes (`poll_live()`): mute, mode,
/// the gain in Manual, the monitor levels, and Auto Level's rows in Auto.
/// A gain the device moves in Auto Level is read but not shown.
#[derive(PartialEq)]
struct ShownLive {
    muted: bool,
    mode: InputMode,
    manual_gain_tenths: Option<u16>,
    monitor_mix: u8,
    playback_mix: u8,
    auto_level: Option<(protocol::MicPosition, protocol::AutoTone)>,
}

fn shown_live(model: DeviceModel, state: &protocol::DeviceState) -> ShownLive {
    let manual = state.mode == InputMode::Manual;
    ShownLive {
        muted: state.muted,
        mode: state.mode,
        manual_gain_tenths: manual.then_some(state.gain_tenths),
        monitor_mix: model.monitor_mix_as_stored(state.monitor_mix),
        playback_mix: state.playback_mix,
        auto_level: (!manual).then_some((state.auto_position, state.auto_tone)),
    }
}

/// A TUI write that takes at least this long pushes the next live poll back
/// from when it ended rather than when it started (`send_from_tui()`).
const SLOW_WRITE: Duration = Duration::from_millis(100);

/// Write an action from a key, click or wheel. The next live poll waits a
/// second: whether a device applies a write before acking it is unconfirmed,
/// so a poll straight after could read the old value and show it as changed
/// on the device, and the next arrow key would step from it.
fn send_from_tui(
    app: &mut App,
    device: &mut Option<ShureDevice>,
    action: DeviceAction,
    before: Option<protocol::DeviceState>,
    now: Instant,
    loop_state: &mut LoopState,
) {
    // A mute still goes through while the settings are unread, and a mode
    // switch can leave them unread (`resync_after_mode()`): both say so.
    // Other writes are refused then, with the hint already, and a status such
    // as "Factory reset sent" or a preset rename shouldn't gain it.
    let says_unread = matches!(action, DeviceAction::SetMute(_) | DeviceAction::SetMode(_));
    // Timed from when a slow write ends: a preset load takes about a second.
    // `now` is the step's clock (the harness's is fake), so the write's own
    // time is added to it. One under `SLOW_WRITE` moves the poll too little to
    // matter and isn't counted, which keeps the harness's ticks exact.
    let started = Instant::now();
    // A step counts from the value shown, and the live poll waits a second
    // after each write, so another shurectl may have changed that value
    // meanwhile (a Stream Deck `--gain`): a step from the stale one would jump
    // the level. Read the device first, in the same turn as the write, and
    // step only if nothing but mute changed there; the status names what did.
    let mut turn = None;
    let mut read_before = None;
    if let (Some(base), Some(dev), Some(step)) = (&before, device.as_ref(), Step::of(&action))
        && app.device_connected
        && !app.state_unread
    {
        match dev.exclusive() {
            Ok(exclusive) => match read_before_step(app, device, base, step) {
                Some(polled) => {
                    turn = Some(exclusive);
                    read_before = Some(polled);
                }
                None => {
                    drop(exclusive);
                    loop_state.last_live_poll = now;
                    return;
                }
            },
            Err(e) => {
                recover_from_failure(app, device, &action, before.clone(), &e);
                return;
            }
        }
    }
    apply_action(app, device, action, read_before.or(before));
    drop(turn);
    let took = started.elapsed();
    loop_state.last_live_poll = now
        + if took >= SLOW_WRITE {
            took
        } else {
            Duration::ZERO
        };
    if says_unread {
        note_unread(app);
    }
}

impl LoopState {
    fn new(now: Instant) -> Self {
        Self {
            last_presence_poll: now,
            last_live_poll: now,
            seen_back: false,
            pending_scroll: None,
            more_queued: false,
            picker_key: None,
            last_enter: None,
            confirm_due: None,
        }
    }
}

/// One pass of the event loop after a frame is drawn: route `event` (if any)
/// through `handle_key()` or the mouse hit map into `apply_action()`, flush a
/// pending wheel adjustment, and poll for the device every
/// `PRESENCE_POLL_INTERVAL`. `fits` is `ui::fits()` for the frame just drawn:
/// below the minimum size only the notice is on screen, so keys only quit and
/// mouse events are dropped, as they are when writing a pending wheel
/// adjustment changed the screen they were aimed at. Mute, mode, gain and the monitor levels are read
/// every `LIVE_POLL_INTERVAL` (`poll_live()`), losing the device clears the
/// meter's input and buffered readings, and a running gain check takes the
/// meter's peak.
/// `now` is passed in so the `--qa` harness can run the
/// same code on a fake clock.
fn step(
    app: &mut App,
    device: &mut Option<ShureDevice>,
    hits: &mouse::HitMap,
    fits: bool,
    event: Option<Event>,
    now: Instant,
    loop_state: &mut LoopState,
) {
    let was_connected = app.device_connected;
    let status_before = app.status_message.clone();
    let queued = event.is_some();
    let event = event.filter(|event| !loop_state.held_from_picker(event, now));
    if let Some(event) = event {
        let scroll_target = match event {
            Event::Mouse(MouseEvent {
                kind: MouseEventKind::ScrollUp | MouseEventKind::ScrollDown,
                column,
                row,
                ..
            }) => Some(hits.target_at(column, row)),
            Event::Key(_)
            | Event::Mouse(_)
            | Event::Resize(_, _)
            | Event::FocusGained
            | Event::FocusLost
            | Event::Paste(_) => None,
        };
        // Write a pending wheel adjustment before this event can change the
        // screen, unless it is another tick on the same control: writes stay in
        // input order, and each one's `before` holds only its own change. A
        // button release, resize or focus change can't act, so the burst goes on.
        let can_act = match event {
            Event::Key(KeyEvent {
                kind: KeyEventKind::Press,
                ..
            }) => true,
            Event::Mouse(MouseEvent { kind, .. }) => is_mouse_input(kind),
            Event::Key(_)
            | Event::Resize(_, _)
            | Event::FocusGained
            | Event::FocusLost
            | Event::Paste(_) => false,
        };
        let arrow = matches!(
            event,
            Event::Key(KeyEvent {
                kind: KeyEventKind::Press,
                code: KeyCode::Left | KeyCode::Right | KeyCode::Char('h' | 'l'),
                ..
            })
        );
        let same_control = match (&loop_state.pending_scroll, scroll_target) {
            (Some(pending), Some(Some(mouse::Target::Control(focus)))) => pending.focus == focus,
            (Some(pending), None) => {
                arrow && pending.focus == app.focus && Step::of(&pending.action).is_some()
            }
            (Some(_), Some(_)) | (None, _) => false,
        };
        // Writing a pending wheel adjustment can change the mode, a value or
        // focus after this frame was drawn: a failed write is undone or read
        // back, and some that land re-read the device (`resync_after_mode()`,
        // the MV7's Auto Level rows). A mouse event is aimed at the frame on
        // screen, so it is dropped then: a click on an option counts its steps
        // from the option shown as active.
        let mut frame_stale = false;
        if can_act && !same_control {
            let drawn = loop_state
                .pending_scroll
                .is_some()
                .then(|| (app.device_state.clone(), app.focus, app.active_tab));
            flush_scroll(app, device, loop_state, now);
            frame_stale = drawn.is_some_and(|(state, focus, tab)| {
                state != app.device_state || focus != app.focus || tab != app.active_tab
            });
        }
        let before = can_act.then(|| app.device_state.clone());
        let tab_before = app.active_tab;
        let enter = matches!(
            event,
            Event::Key(KeyEvent {
                kind: KeyEventKind::Press,
                code: KeyCode::Enter,
                ..
            })
        );
        let enter_on_prompt = enter && fits && prompt_open(app);
        // A `q` right after the Enter that would have confirmed.
        let mut quits_confirming = false;
        if enter_on_prompt {
            loop_state.enter_on_prompt(now);
        } else if let Event::Key(KeyEvent {
            kind: KeyEventKind::Press,
            code,
            modifiers,
            ..
        }) = event
            && loop_state.confirm_due.take().is_some()
            && fits
            && is_quit_key(code, modifiers)
            && !is_ctrl_c(code, modifiers)
        {
            quits_confirming = prompt_open(app);
        }
        if enter {
            loop_state.last_enter = Some(now);
        }
        let action = match event {
            Event::Key(key) if key.kind == KeyEventKind::Press && !fits => {
                handle_key_too_small(app, key.code, key.modifiers);
                None
            }
            // Nothing on the notice is clickable, and a click would still
            // cancel a name edit or a Factory Reset confirmation.
            Event::Mouse(_) if !fits => None,
            Event::Mouse(event) if frame_stale => {
                note_stale_mouse(app, event.kind);
                None
            }
            // Confirmed below, once it turns out to stand alone.
            Event::Key(_) if enter_on_prompt => None,
            // Quitting would drop that Enter without a word, so it cancels
            // first, as any other key does.
            Event::Key(_) if quits_confirming => {
                let action = handle_key(app, KeyCode::Esc, KeyModifiers::NONE);
                app.status_message.push_str(" Press q again to quit.");
                action
            }
            Event::Key(key) if key.kind == KeyEventKind::Press => {
                app.armed_preset_action = None;
                handle_key_on_fresh_presets(app, key.code, key.modifiers)
            }
            Event::Mouse(event) => {
                // A click or wheel step is no more typing for a prompt or name
                // edit cut short; pointer movement, drags, horizontal scroll
                // and a button release from an earlier click are not.
                if is_mouse_input(event.kind) {
                    app.input_cut_short = false;
                    app.prompt_closed_by_device = false;
                }
                let action = mouse::handle_mouse(app, event, hits)
                    .and_then(|key| handle_key_on_fresh_presets(app, key, KeyModifiers::NONE));
                // Left over when the click's Enter didn't reach a strip.
                app.pill_presses = None;
                action
            }
            Event::Key(_)
            | Event::Resize(_, _)
            | Event::FocusGained
            | Event::FocusLost
            | Event::Paste(_) => None,
        };
        // A click or wheel tick the prompt ignores leaves the Enter before it
        // to confirm; one that closed the prompt doesn't.
        if !prompt_open(app) {
            loop_state.confirm_due = None;
        }
        if app.active_tab == app::Tab::Presets && tab_before != app::Tab::Presets {
            reread_presets(app);
        }
        // A held arrow's repeats that wait behind a slow write go out as one,
        // or the level would keep moving after the key is let go.
        let held_arrow = |action: &DeviceAction| {
            arrow
                && Step::of(action).is_some()
                && (loop_state.more_queued || loop_state.pending_scroll.is_some())
        };
        match action {
            Some(action) if scroll_target.is_some() || held_arrow(&action) => {
                // Only a burst on this control can still be pending.
                let (started, before) = match (loop_state.pending_scroll.take(), before) {
                    (Some(pending), _) => (pending.started, pending.before),
                    (None, before) => (now, before.unwrap_or_else(|| app.device_state.clone())),
                };
                loop_state.pending_scroll = Some(PendingScroll {
                    focus: app.focus,
                    action,
                    started,
                    before,
                });
            }
            Some(action) => send_from_tui(app, device, action, before, now, loop_state),
            None => {}
        }
    }

    // Only once nothing is queued: a repeat may be waiting behind a slow poll.
    if !queued && loop_state.confirm_due.is_some_and(|due| now >= due) {
        loop_state.confirm_due = None;
        if fits && prompt_open(app) {
            let before = app.device_state.clone();
            if let Some(action) = handle_key(app, KeyCode::Enter, KeyModifiers::NONE) {
                send_from_tui(app, device, action, Some(before), now, loop_state);
            }
        }
    }

    let poll_due = now.duration_since(loop_state.last_presence_poll) >= PRESENCE_POLL_INTERVAL;
    let live_poll_due = || now.duration_since(loop_state.last_live_poll) >= LIVE_POLL_INTERVAL;
    // A pending wheel write goes out before a poll, so if it fails, putting
    // back its `before` state can't undo a change the poll just read.
    if loop_state.pending_scroll.as_ref().is_some_and(|pending| {
        !queued
            || app.should_quit
            || poll_due
            || live_poll_due()
            || now.duration_since(pending.started) >= SCROLL_FLUSH_INTERVAL
    }) {
        flush_scroll(app, device, loop_state, now);
    }

    // Asked again: the flush above pushes the live poll back.
    if now.duration_since(loop_state.last_live_poll) >= LIVE_POLL_INTERVAL {
        loop_state.last_live_poll = now;
        poll_live(app, device);
    }

    if poll_due {
        loop_state.last_presence_poll = now;
        poll_presence(app, device, &mut loop_state.seen_back);
    }

    // The device's input leaves with it: drop its Info row and buffered
    // readings so the bar and "pk" clear at once, in `--qa` too.
    // `run_event_loop()` drops the `Meter`.
    if was_connected && !app.device_connected {
        app.meter_input = None;
        clear_peak_window(app);
    }

    // After the polls, so a check stops on the gain or mode they just read.
    app.sample_gain_check(
        now,
        app.status_message != status_before,
        loop_state.pending_scroll.is_some(),
    );
}

/// Whether a prompt waits for a confirming Enter.
fn prompt_open(app: &App) -> bool {
    app.confirming_factory_reset || app.confirming_preset_load.is_some()
}

/// Read the preset files again when the Presets tab opens, and before a key
/// acts on a slot: they can be edited by hand, or saved by another shurectl,
/// while the TUI runs.
fn reread_presets(app: &mut App) {
    for (index, read) in presets::read_presets().into_iter().enumerate() {
        (app.presets[index], app.preset_problems[index]) = match read {
            Ok(slot) => (slot, None),
            Err(e) => (None, Some(PresetProblem::of(&e))),
        };
    }
}

/// Status for a preset whose file was deleted outside shurectl.
fn preset_gone_note(index: usize) -> String {
    format!(
        "Preset {}'s file is gone, so the slot is empty. Press s to save here.",
        index + 1
    )
}

/// `handle_key()`, after reading the preset files again for a key that acts on
/// a slot. When the slot's file is no longer what the screen showed, `s` and
/// `d` only show it: the key was meant for the preset seen before, and would
/// destroy this one. Enter goes on with what the file holds now.
fn handle_key_on_fresh_presets(
    app: &mut App,
    code: KeyCode,
    mods: KeyModifiers,
) -> Option<DeviceAction> {
    let slot = match app.focus {
        app::Focus::PresetName(i) => Some((i, false)),
        app::Focus::PresetActions(i) => Some((i, true)),
        _ => None,
    };
    let free = app.active_tab == app::Tab::Presets
        && !app.editing_name()
        && app.confirming_preset_load.is_none()
        && !app.help_visible
        && !app.firmware_notice_open()
        && !app.input_cut_short
        && !ctrl_shortcut(code, mods);
    let again = match (code, slot) {
        (KeyCode::Char('s'), _) => Some("press s to save over it"),
        (KeyCode::Char('d') | KeyCode::Delete, Some((_, true))) => Some("press d to delete it"),
        (KeyCode::Enter | KeyCode::Char(' '), _) => None,
        _ => return handle_key(app, code, mods),
    };
    let Some((index, _)) = slot.filter(|_| free) else {
        return handle_key(app, code, mods);
    };
    let folder_failed = app.preset_problems[index]
        .as_ref()
        .is_some_and(|problem| !problem.is_file());
    // Compared as text: a hand-edited `nan` never equals itself.
    let shown = |app: &App| format!("{:?} {:?}", app.presets[index], app.preset_problems[index]);
    let before = shown(app);
    reread_presets(app);
    // A folder that can be used again and holds no such file leaves the slot as
    // it looked: nothing to save over, and no file that has gone.
    let empty = app.presets[index].is_none() && app.preset_problems[index].is_none();
    if shown(app) == before || (folder_failed && empty) {
        return handle_key(app, code, mods);
    }
    let number = index + 1;
    if let Some(problem) = &app.preset_problems[index] {
        app.set_err(format!(
            "Preset {number} can't be read: {}",
            problem.cause()
        ));
    } else if app.presets[index].is_none() {
        app.set_err(preset_gone_note(index));
    } else if let Some(again) = again {
        app.set_err(format!(
            "Preset {number} was changed outside shurectl. Check it, then {again}."
        ));
    } else {
        return handle_key(app, code, mods);
    }
    // Spent here, as `handle_key()` would.
    app.prompt_closed_by_device = false;
    None
}

fn handle_key(app: &mut App, code: KeyCode, mods: KeyModifiers) -> Option<DeviceAction> {
    // Until the device's settings have been read, the state holds defaults
    // (36 dB gain), and a write based on it could jump far from the real value.
    // Refuse such writes and undo the change the key made to the screen.
    let unread = app
        .state_unread
        .then(|| (app.device_state.clone(), app.focus));
    // The same while the device is shown disconnected, with Mute the
    // exception (`refused_while_disconnected()`).
    let lost = app
        .shown_disconnected()
        .then(|| (app.device_state.clone(), app.focus));
    let action = key_action(app, code, mods)?;
    if let Some((state, focus)) = lost
        && refused_while_disconnected(app, &action)
    {
        app.device_state = state;
        app.focus = focus;
        app.set_err(app.disconnected_refusal());
        return None;
    }
    match unread {
        Some((state, focus)) if !reads_no_state(&action) => {
            app.device_state = state;
            app.focus = focus;
            app.set_err(STATE_UNREAD_HINT);
            None
        }
        Some(_) | None => Some(action),
    }
}

/// While the too-small notice hides what a key would change, keys only quit
/// or cancel. Ctrl+C always quits. While a name is being edited nothing else does (Ctrl+Q
/// too would be a `q` meant for the name). While keys are held back after a
/// lost device cut a prompt or name edit short (`App::input_cut_short`),
/// `q` doesn't but Ctrl+Q does, as at full size. Otherwise `q` quits too. Any
/// key still disarms a half-clicked preset action, as it does normally, and
/// cancels a Factory Reset or preset load prompt, as any key but Enter does at
/// full size: an Enter here can't confirm what the notice hides.
fn handle_key_too_small(app: &mut App, code: KeyCode, mods: KeyModifiers) {
    app.armed_preset_action = None;
    // As in `key_action()`: a key after a prompt closed spends it.
    app.prompt_closed_by_device = false;
    if std::mem::take(&mut app.confirming_factory_reset) {
        app.set_ok("Factory reset cancelled.");
    }
    if app.confirming_preset_load.take().is_some() {
        app.set_ok("Preset load cancelled.");
    }
    app.should_quit |= if app.editing_name() {
        is_ctrl_c(code, mods)
    } else {
        let held_back = app.input_cut_short && !mods.contains(KeyModifiers::CONTROL);
        is_quit_key(code, mods) && !held_back
    };
}

/// The keys that quit: `q`, `Q` and Ctrl+C.
fn is_quit_key(code: KeyCode, mods: KeyModifiers) -> bool {
    matches!(code, KeyCode::Char('q') | KeyCode::Char('Q')) || is_ctrl_c(code, mods)
}

/// Whether a character key with `mods` types its character. Not with Ctrl, but
/// Windows reports AltGr, which types `@` on a German layout, as Ctrl+Alt.
fn types_text(mods: KeyModifiers) -> bool {
    !mods.contains(KeyModifiers::CONTROL) || mods.contains(KeyModifiers::ALT)
}

fn is_ctrl_c(code: KeyCode, mods: KeyModifiers) -> bool {
    code == KeyCode::Char('c') && mods.contains(KeyModifiers::CONTROL)
}

/// A character key held with Ctrl: no key of shurectl's but the quit keys.
fn ctrl_shortcut(code: KeyCode, mods: KeyModifiers) -> bool {
    matches!(code, KeyCode::Char(_)) && !types_text(mods)
}

/// The action a key asks for, after applying its UI-only effects.
fn key_action(app: &mut App, code: KeyCode, mods: KeyModifiers) -> Option<DeviceAction> {
    // ── Preset or device name editing mode ────────────────────────────────────
    // Handled before the quit keys so `q` can be typed in a name, and Ctrl+C
    // doesn't quit while editing.
    // Keys still meant for a prompt or name edit that losing the device
    // closed (`App::input_cut_short`): the Enter that would have confirmed or
    // saved it must not toggle Mute instead.
    // A key after a prompt closed: whatever it was meant for, it's spent.
    app.prompt_closed_by_device = false;
    if app.input_cut_short {
        match code {
            KeyCode::Enter | KeyCode::Char(' ') | KeyCode::Esc => {
                app.input_cut_short = false;
                app.set_ok("Losing the device closed it, so nothing was sent. Keys work again.");
                return None;
            }
            KeyCode::Char(_) | KeyCode::Backspace if types_text(mods) => {
                app.set_err(INPUT_CUT_SHORT_NOTE);
                return None;
            }
            _ => app.input_cut_short = false,
        }
    }
    if app.editing_name() {
        // Characters, not bytes: a preset name may hold any, and a device
        // name only ASCII (`is_device_name_char()`), one byte each.
        let (max_len, device_name) = if app.editing_device_name {
            (protocol::DEVICE_NAME_MAX_LEN, true)
        } else {
            (PRESET_NAME_MAX_CHARS, false)
        };
        match code {
            // Shown disconnected, nothing would be sent: the editor stays
            // open with what was typed, for an Enter once it reconnects.
            KeyCode::Enter if device_name && app.shown_disconnected() => {
                app.set_err(app.disconnected_refusal());
            }
            // The same while the settings are unread, which refuses a rename.
            KeyCode::Enter if device_name && app.state_unread => {
                app.set_err(unread_hint(app));
            }
            KeyCode::Enter if device_name => {
                app.editing_device_name = false;
                let name = std::mem::take(&mut app.name_draft);
                if name.trim().is_empty() {
                    app.set_err("The device name can't be empty.");
                } else {
                    return Some(DeviceAction::RenameDevice(name));
                }
            }
            KeyCode::Enter => {
                app.editing_preset_name = false;
                let name = std::mem::take(&mut app.name_draft);
                let i = app.editing_preset_index;
                if name.trim().is_empty() {
                    app.set_err("The preset name can't be empty.");
                } else if let Some(slot) = &mut app.presets[i] {
                    app.preset_name_before = Some(std::mem::replace(&mut slot.name, name));
                    return Some(DeviceAction::PersistPresetName(i));
                }
            }
            KeyCode::Esc => {
                app.editing_preset_name = false;
                app.editing_device_name = false;
                app.name_draft.clear();
            }
            KeyCode::Backspace => {
                app.name_draft.pop();
            }
            KeyCode::Char(c)
                if types_text(mods)
                    && app.name_draft.chars().count() < max_len
                    && (!device_name || protocol::is_device_name_char(c)) =>
            {
                app.name_draft.push(c);
            }
            _ => {}
        }
        return None;
    }

    if is_quit_key(code, mods) {
        app.should_quit = true;
        return None;
    }

    if app.confirming_factory_reset {
        match code {
            KeyCode::Enter => {
                app.confirming_factory_reset = false;
                return Some(DeviceAction::FactoryReset);
            }
            _ => {
                app.confirming_factory_reset = false;
                app.set_ok("Factory reset cancelled.");
                return None;
            }
        }
    }

    if let Some(index) = app.confirming_preset_load.take() {
        if code == KeyCode::Enter {
            return Some(DeviceAction::LoadPreset(index));
        }
        app.set_ok("Preset load cancelled.");
        return None;
    }

    if app.help_visible {
        if matches!(code, KeyCode::Char('?') | KeyCode::Esc) {
            app.help_visible = false;
        }
        return None;
    }

    if app.firmware_notice_open() {
        if matches!(code, KeyCode::Char('u') | KeyCode::Esc) {
            app.firmware_notice_visible = false;
        }
        return None;
    }

    // Ctrl+D is not `d`, which deletes a preset, nor Ctrl+L `l`.
    if ctrl_shortcut(code, mods) {
        return None;
    }

    match code {
        KeyCode::Char('?') => {
            app.help_visible = true;
            None
        }
        // Does nothing unless an update is available, as the header shows.
        KeyCode::Char('u') => {
            app.firmware_notice_visible = app.firmware_update().is_some();
            None
        }
        KeyCode::Char('r') => Some(DeviceAction::Refresh),
        KeyCode::Tab => {
            app.next_tab();
            None
        }
        // Terminals send Shift+Tab as its own back-tab key, not Tab with SHIFT set.
        KeyCode::BackTab => {
            app.prev_tab();
            None
        }
        KeyCode::Up | KeyCode::Char('k') => {
            app.focus_prev();
            None
        }
        KeyCode::Down | KeyCode::Char('j') => {
            app.focus_next();
            None
        }
        KeyCode::Left | KeyCode::Char('h') => app.adjust_focused(-1),
        KeyCode::Right | KeyCode::Char('l') => app.adjust_focused(1),
        KeyCode::Enter | KeyCode::Char(' ') => {
            if let app::Focus::PresetName(i) = app.focus
                && let Some(slot) = &app.presets[i]
            {
                // Keep an independent draft so cancelling never changes the preset.
                app.name_draft.clone_from(&slot.name);
                app.editing_preset_name = true;
                app.editing_preset_index = i;
                return None;
            }
            match app.focus {
                // On models without the control (such as the MV7's inert Info
                // focus), Enter and Space do nothing in any connection state.
                app::Focus::DeviceName if !app.device_model.has_device_rename() => return None,
                app::Focus::FactoryReset if !app.supports_factory_reset() => return None,
                app::Focus::DeviceName | app::Focus::FactoryReset => {
                    // Neither can go until the settings are read (`reads_no_state()`),
                    // nor while the device is shown disconnected
                    // (`refused_while_disconnected()`), so don't start one only to
                    // refuse it at the end, losing what was typed.
                    if app.shown_disconnected() {
                        app.set_err(app.disconnected_refusal());
                        return None;
                    }
                    if app.state_unread {
                        app.set_err(STATE_UNREAD_HINT);
                        return None;
                    }
                    if app.focus == app::Focus::DeviceName {
                        // An independent draft, so cancelling never changes the name.
                        app.name_draft = match app.device_state.device_name.as_str() {
                            "Unknown" => String::new(),
                            // Only what can be sent back: a name set elsewhere
                            // may hold other characters.
                            name => name
                                .chars()
                                .filter(|&c| protocol::is_device_name_char(c))
                                .collect(),
                        };
                        app.editing_device_name = true;
                    } else {
                        app.confirming_factory_reset = true;
                        app.set_err(
                            "! Erase all device settings? Enter confirms, any other key cancels.",
                        );
                    }
                    return None;
                }
                app::Focus::Firmware => {
                    app.firmware_notice_visible = app.firmware_update().is_some();
                    return None;
                }
                _ => {}
            }
            app.toggle_focused()
        }
        KeyCode::Char('s') if app.active_tab == app::Tab::Presets => {
            if let app::Focus::PresetName(i) | app::Focus::PresetActions(i) = app.focus {
                if unreadable_file(app, i) {
                    let on_actions = matches!(app.focus, app::Focus::PresetActions(_));
                    app.set_err(unreadable_preset_note(i, on_actions));
                    return None;
                }
                Some(DeviceAction::SavePreset(i))
            } else {
                None
            }
        }
        KeyCode::Char('f') if app.can_flatten_eq() => Some(DeviceAction::FlattenEq),
        KeyCode::Char('g') if app.active_tab == app::Tab::Main => {
            app.toggle_gain_check();
            None
        }
        KeyCode::Esc if app.active_tab == app::Tab::Main => {
            app.close_gain_check();
            None
        }
        KeyCode::Char('d') | KeyCode::Delete if app.active_tab == app::Tab::Presets => {
            if let app::Focus::PresetActions(i) = app.focus {
                if app.presets[i].is_some() || unreadable_file(app, i) {
                    Some(DeviceAction::DeletePreset(i))
                } else {
                    None
                }
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Send `action` to the device: the only place that writes to it. `before` is
/// the state before the key changed the screen, put back if the write clearly
/// didn't land; `None` when no key changed it (a presence poll's reconnect).
fn apply_action(
    app: &mut App,
    device: &mut Option<ShureDevice>,
    action: DeviceAction,
    before: Option<protocol::DeviceState>,
) {
    // handle_key() refuses these first and undoes the screen change. This also
    // catches a write queued before the state became unread, or the device
    // was lost, such as a wheel adjustment pending across either.
    // The screen isn't put back: a snapshot from before a loss holds the
    // Mute it had, and putting it back could show Muted over a live mic.
    if refused_while_disconnected(app, &action) {
        app.set_err(app.disconnected_refusal());
        return;
    }
    if app.state_unread && !reads_no_state(&action) {
        app.set_err(STATE_UNREAD_HINT);
        return;
    }
    if matches!(action, DeviceAction::SetMv6MuteBtnDisable(_))
        && app.device_state.mute_btn_disabled.is_none()
    {
        app.report_unavailable_mute_button();
        return;
    }
    if matches!(action, DeviceAction::SetLimiter(_)) && app.device_state.limiter_enabled.is_none() {
        app.report_unavailable_limiter();
        return;
    }
    if matches!(action, DeviceAction::SetMv7PlaybackMix(_)) && app.playback_unread() {
        app.report_unavailable_playback();
        return;
    }
    if matches!(action, DeviceAction::SetGain(_)) && app.gain_locked() {
        app.report_gain_locked();
        return;
    }
    let result = match &action {
        DeviceAction::Refresh => refresh(app, device),
        DeviceAction::Reconnect => reconnect(app, device, Reopen::Replugged),
        DeviceAction::SetGain(gain_tenths) => {
            app.set_ok(gain_line(*gain_tenths));
            send_if_connected(device, |d| d.set_gain(*gain_tenths))
        }
        DeviceAction::SetMode(mode) => {
            app.set_ok(mode_line(*mode));
            let state = &app.device_state;
            send_if_connected(device, |d| {
                d.set_mode(
                    *mode == InputMode::Auto,
                    state.auto_position,
                    state.auto_tone,
                )
            })
            // The switch landed: say so if only the re-read after it fails, so
            // a script doesn't take the error as "nothing changed" and switch
            // again (the MV7 re-reads everything; the MVX2U Gen 1 and MV6 the gain).
            .and_then(|()| {
                resync_after_mode(app, device, *mode)
                    .with_context(|| WriteLanded(mode_switched_note(*mode)))
            })
        }
        DeviceAction::SetAutoPosition(pos) => {
            app.set_ok(position_line(*pos));
            let tone = app.device_state.auto_tone;
            send_if_connected(device, |d| d.set_auto_position(*pos, tone)).and_then(|()| {
                resync_mv7_state(app, device).with_context(|| {
                    WriteLanded(format!(
                        "{}, but the read after it failed",
                        position_line(*pos)
                    ))
                })
            })
        }
        DeviceAction::SetAutoTone(tone) => {
            app.set_ok(tone_line(*tone));
            let position = app.device_state.auto_position;
            send_if_connected(device, |d| d.set_auto_tone(position, *tone)).and_then(|()| {
                resync_mv7_state(app, device).with_context(|| {
                    WriteLanded(format!(
                        "{}, but the read after it failed",
                        tone_line(*tone)
                    ))
                })
            })
        }
        DeviceAction::SetAutoGain(gain) => {
            app.set_ok(match app.device_model {
                DeviceModel::Mv6Gen2 => format!("Target Level → {}", gain.target_level_label()),
                DeviceModel::Mvx2u
                | DeviceModel::Mvx2uGen2
                | DeviceModel::Mv6
                | DeviceModel::Mv7
                | DeviceModel::Mv7Plus => format!("Auto Gain → {gain}"),
            });
            send_if_connected(device, |d| d.set_auto_gain(gain))
        }
        DeviceAction::SetMute(m) => {
            app.set_ok(mute_line(*m));
            send_if_connected(device, |d| d.set_mute(*m)).map(|()| app.mute_unconfirmed = None)
        }
        DeviceAction::SetPhantom(p) => {
            app.set_ok(format!("Phantom → {}", if *p { "48V ON" } else { "OFF" }));
            send_if_connected(device, |d| d.set_phantom(*p))
        }
        DeviceAction::SetLock(locked) => {
            if *locked {
                app.set_ok("Device locked.");
            } else {
                app.set_ok("Device unlocked.");
            }
            send_if_connected(device, |d| d.set_lock(*locked))
        }
        DeviceAction::SetLimiter(en) => {
            app.set_ok(format!("Limiter → {}", if *en { "ON" } else { "OFF" }));
            send_if_connected(device, |d| d.set_limiter(*en))
        }
        DeviceAction::SetCompressor(preset) => {
            app.set_ok(format!("Compressor → {}", preset));
            send_if_connected(device, |d| d.set_compressor(preset))
        }
        DeviceAction::SetHpf(freq) => {
            app.set_ok(format!("HPF → {}", freq));
            send_if_connected(device, |d| d.set_hpf(freq))
        }
        DeviceAction::SetEqEnable(en) => {
            app.set_ok(format!("EQ → {}", if *en { "Enabled" } else { "Bypass" }));
            send_if_connected(device, |d| d.set_eq_enable(*en))
        }
        DeviceAction::SetEqBandEnable(band, en) => {
            app.set_ok(format!(
                "EQ Band {} → {}",
                band + 1,
                if *en { "ON" } else { "OFF" }
            ));
            send_if_connected(device, |d| d.set_eq_band_enable(*band, *en))
        }
        DeviceAction::SetEqBandGain(band, gain_tenths) => {
            let db = *gain_tenths as f32 / 10.0;
            app.set_ok(format!("EQ Band {} → {:+.1} dB", band + 1, db));
            send_if_connected(device, |d| d.set_eq_band_gain(*band, *gain_tenths))
        }
        DeviceAction::FlattenEq => {
            for band in app.device_state.eq_bands.iter_mut() {
                band.gain_db = 0;
            }
            app.set_ok("EQ flattened.");
            send_if_connected(device, |d| {
                // One exchange, as a preset load is: a busy device stops it
                // before the first band, so the old gains can be put back.
                let _exclusive = d.exclusive()?;
                for band in 0..5 {
                    d.set_eq_band_gain(band, 0)?;
                }
                Ok(())
            })
        }
        // ── Named for the MV6, which had them first, and the MV6 Gen 2's ──────
        DeviceAction::SetMv6Denoiser(en) => {
            app.set_ok(format!("Denoiser → {}", if *en { "ON" } else { "OFF" }));
            send_if_connected(device, |d| d.set_mv6_denoiser(*en))
        }
        DeviceAction::SetAdaptationRate(fast) => {
            app.set_ok(format!(
                "Adaptation Rate → {}",
                if *fast { "Fast" } else { "Slow" }
            ));
            send_if_connected(device, |d| d.set_adaptation_rate(*fast))
        }
        DeviceAction::SetMicPreset(preset) => {
            app.set_ok(format!("Mic Preset → {preset}"));
            send_if_connected(device, |d| d.set_mic_preset(*preset))
        }
        DeviceAction::SetToneMode(advanced) => {
            app.set_ok(if *advanced {
                "Tone → Advanced (5-band EQ)"
            } else {
                "Tone → Simple"
            });
            send_if_connected(device, |d| d.set_tone_mode(*advanced))
        }
        DeviceAction::SetDenoiserLevel(level) => {
            app.set_ok(format!("Denoiser Level → {level}%"));
            send_if_connected(device, |d| d.set_denoiser_level(*level))
        }
        DeviceAction::SetMv6PopperStopper(en) => {
            app.set_ok(format!(
                "Popper Stopper → {}",
                if *en { "ON" } else { "OFF" }
            ));
            send_if_connected(device, |d| d.set_mv6_popper_stopper(*en))
        }
        DeviceAction::SetMv6MuteBtnDisable(disabled) => {
            app.set_ok(format!(
                "Mute button → {}",
                if *disabled { "Ignored" } else { "Works" }
            ));
            send_if_connected(device, |d| d.set_mv6_mute_btn_disable(*disabled))
        }
        DeviceAction::SetMv6Tone(tone) => {
            let pct = *tone as i32 * 10;
            let label = if pct < 0 {
                format!("{}% Dark", pct.abs())
            } else if pct > 0 {
                format!("{}% Bright", pct)
            } else {
                "Natural".to_string()
            };
            app.set_ok(format!("Tone → {label}"));
            send_if_connected(device, |d| d.set_mv6_tone(*tone))
        }
        DeviceAction::SetMv6GainLock(locked) => {
            app.set_ok(if *locked {
                "Gain locked.".to_string()
            } else {
                "Gain unlocked.".to_string()
            });
            send_if_connected(device, |d| d.set_mv6_gain_lock(*locked))
        }
        DeviceAction::SetMonitorMix(m) => {
            app.set_ok(monitor_mix_line(app.device_model, *m));
            send_if_connected(device, |d| d.set_monitor_mix(*m))
        }
        DeviceAction::SetMv7PlaybackMix(m) => {
            app.set_ok(playback_mix_line(*m));
            send_if_connected(device, |d| d.set_mv7_playback_mix(*m))
        }
        // ── MV7+ exclusive actions ────────────────────────────────────────────
        DeviceAction::SetMv7ReverbOutput(en) => {
            app.set_ok(format!(
                "Reverb output → {}",
                if *en { "ON" } else { "OFF" }
            ));
            send_if_connected(device, |d| d.set_mv7_reverb_output(*en))
        }
        DeviceAction::SetMv7ReverbMonitor(en) => {
            app.set_ok(format!(
                "Reverb monitoring → {}",
                if *en { "ON" } else { "OFF" }
            ));
            send_if_connected(device, |d| d.set_mv7_reverb_monitor(*en))
        }
        DeviceAction::SetMv7ReverbPreset(rtype) => {
            app.set_ok(format!("Reverb type → {}", rtype));
            send_if_connected(device, |d| d.set_mv7_reverb_type(rtype))
        }
        DeviceAction::SetMv7ReverbIntensity(intensity) => {
            app.set_ok(format!("Reverb intensity → {}%", intensity));
            send_if_connected(device, |d| d.set_mv7_reverb_intensity(*intensity))
        }
        DeviceAction::SetMv7LedBehavior(behavior) => {
            app.set_ok(format!("LED behavior → {behavior}"));
            send_if_connected(device, |d| d.set_mv7_led_behavior(*behavior))
        }
        DeviceAction::SetMv7LedBrightness(brightness) => {
            app.set_ok(format!("LED brightness → {brightness}"));
            send_if_connected(device, |d| d.set_mv7_led_brightness(*brightness))
        }
        DeviceAction::SetMv7LedLiveTheme(theme) => {
            app.set_ok(format!("LED live theme → {theme}"));
            send_if_connected(device, |d| d.set_mv7_led_live_theme(*theme))
        }
        DeviceAction::SetMv7LedSolidTheme(theme) => {
            app.set_ok(format!("LED solid theme → {theme}"));
            send_if_connected(device, |d| d.set_mv7_led_solid_theme(*theme))
        }
        DeviceAction::SetMv7LedPulsingTheme(theme) => {
            app.set_ok(format!("LED pulsing theme → {theme}"));
            send_if_connected(device, |d| d.set_mv7_led_pulsing_theme(*theme))
        }
        DeviceAction::SetMv7LedSolidRgb(rgb) => {
            app.set_ok(format!(
                "LED solid color → #{:02X}{:02X}{:02X}",
                rgb[0], rgb[1], rgb[2]
            ));
            send_if_connected(device, |d| d.set_mv7_led_solid_color(*rgb))
        }
        DeviceAction::SetMv7LedPulsingRgb(rgb) => {
            app.set_ok(format!(
                "LED pulsing color → #{:02X}{:02X}{:02X}",
                rgb[0], rgb[1], rgb[2]
            ));
            send_if_connected(device, |d| d.set_mv7_led_pulsing_color(*rgb))
        }
        DeviceAction::SetMv7LedLiveEdgeRgb(rgb) => {
            app.set_ok(format!(
                "LED live edge → #{:02X}{:02X}{:02X}",
                rgb[0], rgb[1], rgb[2]
            ));
            send_if_connected(device, |d| d.set_mv7_led_live_edge(*rgb))
        }
        DeviceAction::SetMv7LedLiveMiddleRgb(rgb) => {
            app.set_ok(format!(
                "LED live middle → #{:02X}{:02X}{:02X}",
                rgb[0], rgb[1], rgb[2]
            ));
            send_if_connected(device, |d| d.set_mv7_led_live_middle(*rgb))
        }
        DeviceAction::SetMv7LedLiveInteriorRgb(rgb) => {
            app.set_ok(format!(
                "LED live interior → #{:02X}{:02X}{:02X}",
                rgb[0], rgb[1], rgb[2]
            ));
            send_if_connected(device, |d| d.set_mv7_led_live_interior(*rgb))
        }
        // ── MV7 exclusive actions ─────────────────────────────────────────────
        DeviceAction::SetEqPreset(preset) => {
            app.set_ok(format!("EQ → {preset}"));
            send_if_connected(device, |d| d.set_eq_preset(*preset))
        }
        DeviceAction::SetLedLiveMeter(en) => {
            app.set_ok(format!("Live Meter → {}", if *en { "ON" } else { "OFF" }));
            send_if_connected(device, |d| d.set_led_live_meter(*en))
        }
        DeviceAction::SetLedNightMode(en) => {
            app.set_ok(format!("Night Mode → {}", if *en { "ON" } else { "OFF" }));
            send_if_connected(device, |d| d.set_led_night_mode(*en))
        }
        // ── Preset actions ────────────────────────────────────────────────────
        DeviceAction::SavePreset(i) => {
            // Keeps the name in the file, which may have changed since it was
            // read. One that no longer parses isn't saved over.
            match presets::load_preset(*i) {
                Ok(file) => {
                    let name = file
                        .as_ref()
                        .or(app.presets[*i].as_ref())
                        .map(|s| s.name.clone())
                        .unwrap_or_else(|| format!("Preset {}", i + 1));
                    let slot =
                        PresetSlot::from_device_state(name, &app.device_state, app.device_model);
                    presets::save_preset(*i, &slot).map(|()| {
                        app.set_ok(format!("Saved to \"{}\".", slot.name));
                        app.presets[*i] = Some(slot);
                    })
                }
                Err(e) => {
                    app.presets[*i] = None;
                    app.preset_problems[*i] = Some(PresetProblem::of(&e));
                    Err(e)
                }
            }
        }
        DeviceAction::LoadPreset(i) => {
            app.load_cut_short = None;
            if let Some(saved) = &app.presets[*i] {
                let playback_skipped = app.playback_unread() && saved.saved_playback_mix() > 0;
                let slot = &saved.for_load(app.playback_unread());
                let auto_level_before =
                    (app.device_state.auto_position, app.device_state.auto_tone);
                // Shown in Auto Level they are known, which demo mode has no
                // readback to record.
                if app.device_state.mode == InputMode::Auto {
                    app.device_state.auto_level_known = true;
                }
                let write_monitor_mix =
                    apply_preset_to_state(slot, &mut app.device_state, app.device_model);
                let sent = apply_preset_to_device(
                    device,
                    slot,
                    &app.device_state,
                    app.device_model,
                    write_monitor_mix,
                );
                // The preset's Mic Position and Tone may not have landed. The
                // re-read can't tell on an MV7 left in Manual
                // (`keep_unreported()`), so it keeps the ones from before.
                if !matches!(&sent, Ok(outcome) if outcome.refused.is_empty()) {
                    (app.device_state.auto_position, app.device_state.auto_tone) =
                        auto_level_before;
                }
                sent.and_then(|outcome| {
                    // Done, whatever an earlier load that failed left behind.
                    app.partly_loaded = None;
                    let refused = &outcome.refused;
                    let message = format!(
                        "Loaded \"{}\".{}{}{}",
                        slot.name,
                        refused_note(refused),
                        unread_note(
                            slot,
                            &app.device_state,
                            outcome.limiter_unread,
                            app.device_model
                        ),
                        if playback_skipped {
                            app::not_loaded("Playback Level")
                        } else {
                            String::new()
                        }
                    );
                    if refused.is_empty() {
                        app.set_ok(message);
                    } else {
                        app.set_err(message);
                    }
                    // The load landed, under its own lock: the re-read after
                    // it is a second exchange, whose failure (Busy included)
                    // must not put back the values from before the load.
                    resync_mv7_state(app, device).with_context(|| {
                        WriteLanded(format!(
                            "Loaded \"{}\", but the read after it failed",
                            slot.name
                        ))
                    })
                })
            } else {
                app.set_err(format!("Preset slot {} is empty.", i + 1));
                Ok(())
            }
        }
        DeviceAction::DeletePreset(i) => match presets::delete_preset(*i) {
            Ok(()) => {
                app.set_ok(match &app.presets[*i] {
                    Some(slot) => format!("Deleted \"{}\".", slot.name),
                    None => format!("Deleted Preset {}'s unreadable file.", i + 1),
                });
                app.presets[*i] = None;
                app.preset_problems[*i] = None;
                Ok(())
            }
            Err(e) => Err(e),
        },
        DeviceAction::PersistPresetName(i) => {
            let before = app.preset_name_before.take();
            if let Some(mut slot) = app.presets[*i].take() {
                // Only the name changes: the file's settings may have been
                // edited since it was read.
                let renamed = presets::load_preset(*i).and_then(|file| {
                    let Some(file) = file else {
                        return Ok(false);
                    };
                    let name = std::mem::take(&mut slot.name);
                    slot = PresetSlot { name, ..file };
                    presets::save_preset(*i, &slot).map(|()| true)
                });
                match &renamed {
                    Ok(true) => app.set_ok(format!("Renamed to \"{}\".", slot.name)),
                    // Deleted while the name was typed. Saving would bring
                    // back a preset someone removed, so the slot stays empty.
                    Ok(false) => app.set_err(preset_gone_note(*i)),
                    // Show the name the file still has, not the one typed.
                    Err(_) => slot.name = before.unwrap_or(slot.name),
                }
                if !matches!(renamed, Ok(false)) {
                    app.presets[*i] = Some(slot);
                }
                // The file may no longer be readable: show what it holds now.
                if renamed.is_err() {
                    reread_presets(app);
                }
                renamed.map(|_| ())
            } else {
                Ok(())
            }
        }
        DeviceAction::RenameDevice(name) => send_if_connected(device, |d| d.set_device_name(name))
            .map(|()| {
                app.device_state.device_name.clone_from(name);
                app.set_ok(format!("Renamed device to \"{name}\"."));
            }),
        DeviceAction::FactoryReset => send_if_connected(device, |d| d.factory_reset()).map(|()| {
            // Erased, along with what a load that failed partway changed.
            app.partly_loaded = None;
            // So are the settings shown: nothing is saved or written from them
            // until the reconnect reads the device. Mute shows OFF, as a reset
            // may unmute the mic (unconfirmed). Demo mode has nothing to read,
            // so there they'd stay unread for good.
            if device.is_some() {
                keep_read_settings_unread(app);
            }
            // The presence poll sees the reboot as an unplug and reconnects.
            app.set_ok("Factory reset sent — device is restarting and reconnects automatically.");
        }),
    };

    if let Err(e) = result {
        recover_from_failure(app, device, &action, before, &e);
        // A mode switch that didn't happen leaves focus on Mode, so the next
        // Enter retries it instead of acting on the control it moved focus to.
        if let DeviceAction::SetMode(mode) = &action
            && app.device_state.mode != *mode
        {
            app.focus = app::Focus::Mode;
        }
    }

    // A readback, a preset or an undone write may have hidden the focused
    // control or locked the current tab.
    app.settle_focus();
}

/// What an action does, which decides whether it may run before the device's
/// settings have been read (`reads_no_state()`) and how a failure is undone
/// (`recover_from_failure()`).
enum ActionKind {
    /// Reads the device or reconnects to it, and reports its own failures.
    Connection,
    /// Changes preset files only.
    PresetFile,
    /// Saves the shown state as a preset.
    SavePreset,
    /// One write that can't jump a level from stale state: its value doesn't
    /// come from the shown state, or it is mute, an on/off that the screen
    /// shows once written. Mute must work even when a readback failed.
    FixedWrite,
    /// One write built on the shown state.
    Write,
    /// Several writes, which can stop partway.
    Writes,
}

fn action_kind(action: &DeviceAction) -> ActionKind {
    match action {
        DeviceAction::Refresh | DeviceAction::Reconnect => ActionKind::Connection,
        DeviceAction::DeletePreset(_) | DeviceAction::PersistPresetName(_) => {
            ActionKind::PresetFile
        }
        DeviceAction::SavePreset(_) => ActionKind::SavePreset,
        DeviceAction::RenameDevice(_) | DeviceAction::FactoryReset | DeviceAction::SetMute(_) => {
            ActionKind::FixedWrite
        }
        DeviceAction::LoadPreset(_) | DeviceAction::FlattenEq => ActionKind::Writes,
        DeviceAction::SetGain(_)
        | DeviceAction::SetMode(_)
        | DeviceAction::SetAutoPosition(_)
        | DeviceAction::SetAutoTone(_)
        | DeviceAction::SetAutoGain(_)
        | DeviceAction::SetPhantom(_)
        | DeviceAction::SetLock(_)
        | DeviceAction::SetLimiter(_)
        | DeviceAction::SetCompressor(_)
        | DeviceAction::SetHpf(_)
        | DeviceAction::SetEqEnable(_)
        | DeviceAction::SetEqBandEnable(_, _)
        | DeviceAction::SetEqBandGain(_, _)
        | DeviceAction::SetMv6Denoiser(_)
        | DeviceAction::SetMv6PopperStopper(_)
        | DeviceAction::SetMv6MuteBtnDisable(_)
        | DeviceAction::SetMv6Tone(_)
        | DeviceAction::SetMv6GainLock(_)
        | DeviceAction::SetMonitorMix(_)
        | DeviceAction::SetMv7PlaybackMix(_)
        | DeviceAction::SetAdaptationRate(_)
        | DeviceAction::SetDenoiserLevel(_)
        | DeviceAction::SetToneMode(_)
        | DeviceAction::SetMicPreset(_)
        | DeviceAction::SetMv7ReverbOutput(_)
        | DeviceAction::SetMv7ReverbMonitor(_)
        | DeviceAction::SetMv7ReverbPreset(_)
        | DeviceAction::SetMv7ReverbIntensity(_)
        | DeviceAction::SetMv7LedBehavior(_)
        | DeviceAction::SetMv7LedBrightness(_)
        | DeviceAction::SetMv7LedLiveTheme(_)
        | DeviceAction::SetMv7LedSolidTheme(_)
        | DeviceAction::SetMv7LedPulsingTheme(_)
        | DeviceAction::SetMv7LedSolidRgb(_)
        | DeviceAction::SetMv7LedPulsingRgb(_)
        | DeviceAction::SetMv7LedLiveEdgeRgb(_)
        | DeviceAction::SetMv7LedLiveMiddleRgb(_)
        | DeviceAction::SetMv7LedLiveInteriorRgb(_)
        | DeviceAction::SetEqPreset(_)
        | DeviceAction::SetLedLiveMeter(_)
        | DeviceAction::SetLedNightMode(_) => ActionKind::Write,
    }
}

/// Whether `action` may go before the device's settings have been read: it
/// reads them, it touches only the preset files, or it is mute, which
/// refusing would leave live. A rename and Factory Reset, fixed writes too,
/// wait for a read like any other change, so they never come from a screen
/// showing stale values or none.
fn reads_no_state(action: &DeviceAction) -> bool {
    match action_kind(action) {
        ActionKind::Connection | ActionKind::PresetFile => true,
        ActionKind::FixedWrite => matches!(action, DeviceAction::SetMute(_)),
        ActionKind::SavePreset | ActionKind::Write | ActionKind::Writes => false,
    }
}

/// After `action` failed, make the screen show what the device has. A write
/// the device clearly didn't take is undone: a single write to a device that
/// is gone or (the MV7) rejected it, or any write another shurectl kept
/// `Busy`, which sent nothing (a preset load and `f` hold one lock for all
/// their writes). Anything else (a timeout, a re-read that failed after the
/// write landed, several writes that stopped partway) leaves the device's
/// settings unknown: they are read again, or marked unread until `r`.
fn recover_from_failure(
    app: &mut App,
    device: &Option<ShureDevice>,
    action: &DeviceAction,
    before: Option<protocol::DeviceState>,
    e: &anyhow::Error,
) {
    let mut gone = is_disconnect(e);
    // A re-read now would wait as long for the same lock.
    let busy = is_busy(e);
    let was_muted = before.as_ref().is_some_and(|state| state.muted);
    // The write landed and only the read after it failed: the old values are
    // no longer the device's, so they aren't put back.
    let landed = e.downcast_ref::<WriteLanded>().is_some();
    let kind = action_kind(action);
    // Several writes that stopped partway undo nothing; Busy stops them
    // before the first (they hold one lock), so it undoes them too.
    let single = match kind {
        ActionKind::FixedWrite | ActionKind::Write => true,
        ActionKind::Writes
        | ActionKind::Connection
        | ActionKind::PresetFile
        | ActionKind::SavePreset => false,
    };
    let read_back = match kind {
        ActionKind::Connection | ActionKind::PresetFile | ActionKind::SavePreset => None,
        ActionKind::FixedWrite | ActionKind::Write | ActionKind::Writes
            if !landed && (busy || (single && (gone || is_rejected(e)))) =>
        {
            if let Some(state) = before {
                app.device_state = state;
            }
            // Busy means another shurectl was at the device, maybe writing
            // (a Stream Deck --gain), and the live poll waited too: the values
            // put back may be stale. A key queued during the wait must not
            // step from them, so they count as unread until `r`; mute still goes.
            app.state_unread |= busy;
            None
        }
        ActionKind::FixedWrite | ActionKind::Write | ActionKind::Writes => {
            // A load that failed once it was writing. Only a readback can say
            // whether any of it landed, now or after a reconnect.
            if let DeviceAction::LoadPreset(index) = action
                && !landed
                && let Some(before) = before
            {
                // A retry that fails too: what counts is how the settings were
                // before the first, which left some of them changed.
                let first = app.partly_loaded.take();
                let playback_read =
                    !app.playback_unread() && first.as_ref().is_none_or(|load| load.playback_read);
                // On since before a first load that was to leave it on counts
                // too: it is off now only because that load stopped.
                let was_locked = before.mv6_gain_locked
                    || first
                        .as_ref()
                        .is_some_and(|load| load.was_locked && load.locks_gain);
                let before = first.map_or(before, |load| load.before);
                let saved = app.presets[*index]
                    .as_ref()
                    .and_then(|slot| slot.mv6_gain_locked);
                app.load_cut_short = Some(app::LoadCutShort {
                    was_locked,
                    locks_gain: saved.unwrap_or(was_locked),
                    gain_lock_saved: saved.is_some(),
                    playback_read,
                    before,
                });
            }
            // The re-read can't say whether this one landed.
            let wrote_theme = matches!(action, DeviceAction::SetMv7LedPulsingTheme(_))
                || matches!(action, DeviceAction::LoadPreset(i) if app.presets[*i]
                    .as_ref()
                    .is_some_and(|slot| slot.led_pulsing_theme.is_some()));
            if wrote_theme {
                app.device_state.led_pulsing_theme = None;
            }
            let read = match device {
                Some(dev) if !gone && !busy => match reload_state(app, dev) {
                    Ok(_) => true,
                    Err(read_err) => {
                        gone = is_disconnect(&read_err);
                        false
                    }
                },
                Some(_) | None => false,
            };
            app.state_unread |= !read;
            Some(read)
        }
    };
    // A mute nothing could read back may or may not have landed. Show it as
    // off: Muted over a live mic is the worse mistake, and the live poll
    // shows the real state once the device answers.
    let mute_unread = matches!(action, DeviceAction::SetMute(_)) && read_back == Some(false);
    // After any busy write, not only a mute, a Muted still shown may be stale:
    // another shurectl may have unmuted the mic, and the live poll waits on it
    // too. A busy `r` does the same (`wait_if_never_read()`).
    let wrote = match kind {
        ActionKind::FixedWrite | ActionKind::Write | ActionKind::Writes => true,
        ActionKind::Connection | ActionKind::PresetFile | ActionKind::SavePreset => false,
    };
    let mute_stale = busy && wrote && app.device_state.muted;
    if mute_unread || mute_stale {
        app.show_mute_unread();
    }
    if mute_unread {
        // The status calls the mute unknown, whichever way the key switched
        // it, so the poll says what it read.
        app.mute_unconfirmed = Some(true);
    }
    if gone {
        // Whatever was put back, Mute shows OFF.
        forget_on_loss(app);
    }
    // A landed write's note says what happened; the cause under it (Busy, a
    // lost device, a timeout) says why the read after it failed. Unread,
    // the hint goes before the cause, so it fits an 80-column status bar.
    let landed_unread = e
        .downcast_ref::<WriteLanded>()
        .filter(|_| read_back == Some(false) && !gone && !mute_unread)
        .map(|note| {
            let full = format!("{e:#}");
            let cause = full
                .strip_prefix(&format!("{}: ", note.0))
                .unwrap_or(&full)
                .trim_end_matches('.')
                .to_string();
            let hint = if mute_stale {
                LANDED_MUTE_HINT
            } else {
                LANDED_HINT
            };
            format!("{}{hint} {cause}.", note.0)
        });
    let e = if landed {
        format!("{e:#}")
    } else {
        e.to_string()
    };
    // Before the error, which a status bar cuts short. Read back, the note
    // says what to do; not yet, only that part of it may have landed.
    // The read after another write that failed (the MV7's mute) can be the
    // first since a load that did.
    let load_note = match app.load_note.take() {
        Some(note) => format!("{note} "),
        None if matches!(action, DeviceAction::LoadPreset(_)) && app.load_cut_short.is_some() => {
            format!("{}. ", app::PARTLY_LOADED)
        }
        None => String::new(),
    };
    app.set_err(if gone {
        format!(
            "{load_note}Device error: {e} — {}",
            lost_hint(device.as_ref())
        )
    } else {
        match read_back {
            Some(true) => format!("{load_note}Device error: {e}. {READ_BACK_NOTE}"),
            Some(false) if mute_unread => {
                format!("{STATE_UNREAD_HINT} {MUTE_UNKNOWN_NOTE} Device error: {e}.")
            }
            Some(false) => match landed_unread {
                Some(message) => message,
                None => format!("{STATE_UNREAD_HINT} {load_note}Device error: {e}."),
            },
            // Said without `e`'s context, so that it fits and names Busy.
            None if busy => match kind {
                ActionKind::FixedWrite | ActionKind::Write | ActionKind::Writes => {
                    if mute_stale {
                        busy_status(&format!("not sent, {BUSY_MUTE_OFF}"))
                    } else {
                        busy_status("not sent")
                    }
                }
                // `r`, or a reconnect after a replug: nothing was sent.
                ActionKind::Connection | ActionKind::PresetFile | ActionKind::SavePreset => {
                    // `r` that kept the settings shows a Mute shown ON as OFF
                    // (`keep_read_settings_unread()`).
                    if was_muted && !app.device_state.muted {
                        // "nothing read, " too would take it past 80 columns.
                        busy_status(BUSY_MUTE_OFF)
                    } else {
                        busy_status("nothing read")
                    }
                }
            },
            // A reconnect after a replug, or an `r` that lost the device, whose
            // readback failed shows the never-read notice: with Mute alone
            // where it can be sent (`App::shows_no_controls()`).
            None if app.settings_never_read && !gone && matches!(kind, ActionKind::Connection) => {
                never_read_status(app, &e)
            }
            // `r` whose readbacks failed on a device that stayed connected:
            // the settings read before still show, unread (`reconnect()`).
            // The hint and the mute note go first, so that both fit an
            // 80-column status bar.
            None if app.state_unread && !gone && matches!(kind, ActionKind::Connection) => {
                let e = readback_cause(&e);
                if was_muted && !app.device_state.muted {
                    format!("{STATE_UNREAD_HINT} Mute shown OFF. {e}.")
                } else {
                    format!("{STATE_UNREAD_HINT} {e}.")
                }
            }
            // A mute the MV7 rejected: the one write sent while unread.
            None if app.state_unread && !gone && matches!(kind, ActionKind::FixedWrite) => {
                format!("{} Device error: {e}.", unread_hint(app))
            }
            None => match kind {
                ActionKind::PresetFile | ActionKind::SavePreset => {
                    format!("Preset file error: {e}")
                }
                ActionKind::Connection
                | ActionKind::FixedWrite
                | ActionKind::Write
                | ActionKind::Writes => format!("Device error: {e}"),
            },
        }
    });
}

/// Context on the error from the read after a write that landed (the re-read
/// after a mode switch, or after an MV7 Auto Level row), so that
/// `recover_from_failure()` marks the state unread instead of undoing a
/// write the device has. `anyhow` still finds a `Disconnected` or `Busy`
/// under it.
#[derive(Debug)]
struct WriteLanded(String);

impl std::fmt::Display for WriteLanded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Says a mode switch landed when the read after it failed, so a script or
/// user doesn't take the error as "nothing changed" and switch again. The TUI
/// and `--mode` both use it.
fn mode_switched_note(mode: InputMode) -> String {
    format!("{}, but the read after it failed", mode_line(mode))
}

/// Whether `e` means the device is gone (a HID read or write failed), as
/// opposed to a device that is present but refused a command.
fn is_disconnect(e: &anyhow::Error) -> bool {
    e.downcast_ref::<device::Disconnected>().is_some()
}

fn is_rejected(e: &anyhow::Error) -> bool {
    e.downcast_ref::<device::Rejected>().is_some()
}

/// Whether a mouse event is an intentional click or vertical wheel step, rather
/// than pointer movement, a drag, a button release or horizontal scroll.
fn is_mouse_input(kind: MouseEventKind) -> bool {
    match kind {
        MouseEventKind::Down(_) | MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => true,
        MouseEventKind::Up(_)
        | MouseEventKind::Drag(_)
        | MouseEventKind::Moved
        | MouseEventKind::ScrollLeft
        | MouseEventKind::ScrollRight => false,
    }
}

/// Say why a click or wheel step aimed at the previous frame did nothing,
/// after what the pending wheel write said (an error, or a re-read's new
/// values), which matters more.
fn note_stale_mouse(app: &mut App, kind: MouseEventKind) {
    if !is_mouse_input(kind) {
        return;
    }
    // Added once however many clicks are dropped, and never so that it
    // pushes "press r" off an 80-column status bar: that hint shows while
    // the state is unread, and the failure in front of it is what changed
    // the screen, so it explains the dropped click itself.
    let status = app.status_message.trim();
    let after = format!("{status} {STALE_MOUSE_NOTE}");
    let message = if status.is_empty() {
        STALE_MOUSE_NOTE.to_string()
    } else if status.contains(STALE_MOUSE_NOTE) {
        status.to_string()
    } else if ratatui::text::Span::raw(after.as_str()).width() <= STATUS_FIT {
        after
    } else if app.state_unread {
        status.to_string()
    } else {
        format!("{STALE_MOUSE_NOTE} {status}")
    };
    if app.status_is_error {
        app.set_err(message);
    } else {
        app.set_ok(message);
    }
}

/// Status for a click or wheel step dropped because the screen changed under it.
const STALE_MOUSE_NOTE: &str = "The screen changed under the mouse, so that was ignored.";

/// The longest status an 80-column status bar shows whole, after its "✗ ".
const STATUS_FIT: usize = ui::MIN_SIZE.0 as usize - 2;

/// Whether another shurectl kept the device for the whole wait: nothing was
/// sent or read, and the handle is fine.
fn is_busy(e: &anyhow::Error) -> bool {
    e.downcast_ref::<device::Busy>().is_some()
}

/// Re-read the device state. If that fails, the handle has usually gone stale
/// because the device was unplugged; look for the same device again, and if it
/// is back, switch to the new handle and load its state.
///
/// Only a HID failure, or not finding the device again, marks it disconnected.
/// A device that is present but did not answer (an MV7 busy with MOTIV) stays
/// connected; the status bar carries the error.
fn refresh(app: &mut App, device: &mut Option<ShureDevice>) -> Result<()> {
    let Some(dev) = device.as_ref() else {
        app.set_ok("Demo mode — no device to refresh.");
        return Ok(());
    };
    // Waiting for another shurectl, `r` tries for a second, not 5: the
    // live poll also reads it once the lock is free, but only tries without
    // waiting, which a shurectl holding it most of each second can starve.
    let read = if app.is_waiting_for_device() {
        match dev.exclusive_for_labels() {
            Ok(_turn) => reload_state(app, dev),
            Err(_) => {
                app.set_ok(WAITING_FOR_DEVICE);
                return Ok(());
            }
        }
    } else {
        reload_state(app, dev)
    };
    let read_err = match read {
        Ok(skipped) => {
            app.device_connected = true;
            set_read_status(app, "State refreshed from device.", &skipped);
            // The device's input may have come up after it did (a replug):
            // look for it again unless the meter already has it. Also when
            // the meter has gone silent: its stream ended (the audio server
            // restarted), as a running one reads even silence.
            app.meter_restart_pending |=
                !matches!(app.meter_input, Some(meter::MeterInput::Device(_)))
                    || app.meter_is_silent();
            return Ok(());
        }
        Err(e) => e,
    };
    // Nothing was read, and reopening the handle wouldn't get the lock sooner.
    // Not while shown disconnected: the lock is a file, so the dead handle can
    // say Busy before any I/O; the reopen below finds out what is there.
    if is_busy(&read_err) && app.device_connected {
        return wait_if_never_read(app, read_err);
    }
    // Shown disconnected already (the presence poll saw it go), it may have
    // been replugged since, whatever error the old handle gives now.
    let was_connected = app.device_connected;
    app.device_connected = !is_disconnect(&read_err);
    // The lock was free, so the screen no longer waits for another shurectl;
    // a reconnect that finds it busy again says so itself.
    app.waiting_for_device = false;
    // A busy reopened handle keeps its type, so `recover_from_failure()`
    // neither re-reads nor loses "press r".
    let lost = is_disconnect(&read_err) || !was_connected;
    let waited = is_busy(&read_err);
    reconnect(app, device, Reopen::Refresh { lost, waited }).map_err(|e| {
        // The same failure twice (a GET the device doesn't answer) says it
        // once, and a lost device keeps its type, so the status says it
        // reconnects.
        if is_busy(&e) || is_disconnect(&e) || e.to_string() == read_err.to_string() {
            e
        } else {
            anyhow::anyhow!("{read_err}. Reconnect failed: {e}")
        }
    })
}

/// Why `reconnect()` opens the device again.
#[derive(Clone, Copy)]
enum Reopen {
    /// The presence poll found an unplugged device back.
    Replugged,
    /// `r`'s read on the old handle failed; `lost` when it found the device
    /// gone (a HID read or write failed) or the device already showed as
    /// disconnected, so it may have been replugged since. `waited` when that
    /// read already waited its full turn for another shurectl's lock (Busy),
    /// so the new handle's read doesn't wait as long again.
    Refresh { lost: bool, waited: bool },
}

/// Open the same device again and load its state from the new handle. Used by
/// `refresh()` and by the presence poll once an unplugged device is back.
/// Only `r` waits for another shurectl's turn: the presence poll would freeze
/// the screen meanwhile, so it shows the waiting screen, and the live poll
/// reads the device once it is free.
fn reconnect(app: &mut App, device: &mut Option<ShureDevice>, why: Reopen) -> Result<()> {
    let Some(dev) = device.as_ref() else {
        return Ok(());
    };
    let reopened = match dev.reopen() {
        Ok(reopened) => {
            app.reopen_failing = false;
            reopened
        }
        Err(e) => {
            if is_disconnect(&e) {
                app.device_connected = false;
                return Err(e);
            }
            match why {
                Reopen::Refresh { lost: false, .. } => {
                    keep_read_settings_unread(app);
                    return Err(e);
                }
                // The device is back, or may be, and nothing was read on a new
                // handle: as after a replug whose readback failed (below),
                // which can unmute the mic, so Mute shows OFF, never Muted
                // over a live mic. Still disconnected, so the poll tries again.
                Reopen::Refresh { lost: true, .. } | Reopen::Replugged => {
                    mark_never_read(app, &dev.serial_number, &e);
                    app.device_connected = false;
                }
            }
            // The presence poll tries again every 2 s, each time saying the
            // same, rather than that a read failed, as nothing was opened.
            app.set_err(reopen_failed_status(dev.model, &e));
            app.reopen_failing = true;
            return Ok(());
        }
    };
    // A new connection: the theme last chosen may no longer be the device's
    // (a factory reset, MOTIV), nor the MV7's Mic Position and Tone, which are
    // still carried for the next switch to Auto Level but not saved.
    if matches!(why, Reopen::Replugged | Reopen::Refresh { lost: true, .. }) {
        app.device_state.led_pulsing_theme = None;
        app.device_state.auto_level_known = false;
    }
    // Only an `r` that hasn't waited yet waits for the lock: the presence
    // poll would freeze the screen, and a second full wait after a busy read
    // would double it.
    let loaded = if matches!(why, Reopen::Refresh { waited: false, .. }) {
        reload_state(app, &reopened)
    } else {
        // The readback nests inside this guard, so it doesn't wait either.
        reopened
            .exclusive_now()
            .and_then(|_turn| reload_state(app, &reopened))
    };
    let name = reopened.model.display_name();
    let serial_number = reopened.serial_number.clone();
    // Keep the new handle even if its readback failed: the old one may be dead.
    *device = Some(reopened);
    app.meter_restart_pending = true;
    match loaded {
        Ok(skipped) => {
            app.device_connected = true;
            let read = format!("Reconnected to {name} — state loaded.");
            set_read_status(app, &read, &skipped);
            Ok(())
        }
        Err(e) => {
            let new_connection = match why {
                Reopen::Replugged => true,
                // Gone on the reopened handle too: unplugged meanwhile.
                Reopen::Refresh { lost, .. } => {
                    lost || is_disconnect(&e) || app.settings_never_read
                }
            };
            if new_connection {
                // The shown state came from the old handle and may be out of
                // date (the mic unmuted by its replug: muted, replugged, read
                // back unmuted in 3 of 3 tries on the MVX2U Gen 2,
                // 2026-11-20, unconfirmed on other models; a factory reset;
                // or another app changing settings while unplugged): show
                // what a first readback that failed shows.
                mark_never_read(app, &serial_number, &e);
            } else {
                // Still connected: a lost device is a new connection, above.
                keep_read_settings_unread(app);
            }
            if app.waiting_for_device {
                app.set_ok(WAITING_FOR_DEVICE);
                return Ok(());
            }
            Err(e)
        }
    }
}

/// A device that is back but can't be opened (a udev rule, say), while the
/// presence poll keeps trying. The cause comes before the rest, so it shows on
/// an 80-column status bar.
/// Several devices it could be: the poll's retry opens it once the others are
/// unplugged, so the status says to do that, or to pick one with `--device`.
fn reopen_failed_status(model: DeviceModel, e: &anyhow::Error) -> String {
    let name = model.display_name();
    if e.downcast_ref::<device::Ambiguous>().is_some() {
        return format!("Several {name}s: unplug the others, or restart with --device.");
    }
    const RETRYING: &str = " Retrying automatically.";
    let prefix = format!("Can't open {name}: ");
    // "Retrying automatically." may be cut; the cause may not. The udev hint is
    // left to `--list` and the startup error.
    let full = e.to_string();
    let cause = short_cause(&full, STATUS_FIT.saturating_sub(prefix.chars().count()));
    format!("{prefix}{cause}.{RETRYING}")
}

/// Whether `action` writes to a device shown disconnected, and so is refused
/// before anything is sent. Its values were read before the loss and may be
/// stale, so a step from them could jump the level, and a write through a dead
/// handle only fails. Mute is still tried: if the device was marked lost while
/// its handle still works, refusing it would leave the mic live, and on a
/// dead handle it fails as before. Reconnects, `r` and preset files go on.
fn refused_while_disconnected(app: &App, action: &DeviceAction) -> bool {
    if !app.shown_disconnected() || matches!(action, DeviceAction::SetMute(_)) {
        return false;
    }
    match action_kind(action) {
        ActionKind::FixedWrite | ActionKind::Write | ActionKind::Writes => true,
        ActionKind::Connection | ActionKind::PresetFile | ActionKind::SavePreset => false,
    }
}

/// `r` on a device that stayed connected but didn't answer, or that another
/// shurectl kept busy: the settings shown were read on this connection and
/// still show, unread until `r` works, as after a failed write. Whether a
/// replug can go unseen by the old handle is unconfirmed, and the other
/// shurectl may have unmuted the mic, so mute shows OFF as after any read that
/// failed: Muted over a live mic is the worse mistake. A Factory Reset does the
/// same until the device is back.
fn keep_read_settings_unread(app: &mut App) {
    app.state_unread = true;
    app.show_mute_unread();
}

/// Status for a key typed into a prompt or name edit that losing the device
/// closed.
const INPUT_CUT_SHORT_NOTE: &str =
    "Losing the device closed what you were doing; keys are ignored. Press Esc.";

/// Longest preset name, in characters.
const PRESET_NAME_MAX_CHARS: usize = 40;

/// Whether a slot holds a file that couldn't be read, to keep or delete.
fn unreadable_file(app: &App, index: usize) -> bool {
    app.preset_problems[index]
        .as_ref()
        .is_some_and(PresetProblem::is_file)
}

/// Why `s` won't save over a preset slot whose file couldn't be read.
/// `d` only deletes on the actions row, so on the name row the hint names ↓ first.
fn unreadable_preset_note(index: usize, on_actions: bool) -> String {
    if on_actions {
        format!(
            "Preset {}'s file couldn't be read. Press d to delete it, then s to save.",
            index + 1
        )
    } else {
        format!(
            "Preset {}'s file couldn't be read. Press ↓, then d to delete, then s to save.",
            index + 1
        )
    }
}

/// A readback on a new connection (startup, or a reconnect) failed, so
/// nothing shown came from it: show the never-read notice
/// (`App::settings_never_read`), with Mute OFF until the live poll reads it,
/// since Muted over a live mic is the worse mistake. The Mute control shows
/// only where it can be sent: not while another shurectl holds the device
/// (`App::waiting_for_device`), nor while it isn't connected
/// (`App::shows_no_controls()`).
fn mark_never_read(app: &mut App, serial_number: &str, e: &anyhow::Error) {
    app.device_connected = !is_disconnect(e);
    app.state_unread = true;
    app.settings_never_read = true;
    let answered = e.downcast_ref::<device::ReadbackFailed>();
    app.never_read_answered = answered.is_some();
    app.never_read_firmware = answered
        .and_then(device::ReadbackFailed::firmware)
        .map(str::to_owned);
    app.waiting_for_device = is_busy(e);
    app.active_tab = app::Tab::Main;
    app.focus = app::Focus::Mute;
    app.device_state.muted = false;
    app.mute_unconfirmed = Some(false);
    app.device_state.serial_number = serial_number.to_string();
    // Nothing pending may survive onto a screen that doesn't show it: the
    // Enter meant for it would confirm a Factory Reset or save a rename. The
    // keys still meant for it are held back too (`App::input_cut_short`), or
    // that Enter would toggle Mute instead.
    // So are those for a prompt the device closed earlier with no key since
    // (`close_prompts()`). A second call (the presence poll trying again)
    // keeps them held back.
    close_prompts(app);
    let prompt_closed = std::mem::take(&mut app.prompt_closed_by_device);
    app.input_cut_short |= app.editing_name() || prompt_closed;
    app.armed_preset_action = None;
    app.editing_preset_name = false;
    app.editing_device_name = false;
    app.name_draft.clear();
}

/// Close a Factory Reset or preset load prompt the device closed, not a key,
/// and remember it (`App::prompt_closed_by_device`) until the next key, so a
/// failed readback after it holds back the Enter meant for it.
fn close_prompts(app: &mut App) {
    app.prompt_closed_by_device |= prompt_open(app);
    app.confirming_factory_reset = false;
    app.confirming_preset_load = None;
}

/// The status for a readback on a new connection that failed, not busy. The
/// hint comes first so that it shows on an 80-column status bar. While keys
/// meant for what losing the device closed are held back, `r` is one of them
/// (`App::input_cut_short`), so Esc comes first.
fn never_read_status(app: &App, e: &dyn std::fmt::Display) -> String {
    let e = e.to_string();
    let e = readback_cause(&e);
    if app.input_cut_short {
        format!("Couldn't read the settings. Press Esc, then r to retry. {e}.")
    } else {
        format!("Couldn't read the settings. Press r to retry. {e}.")
    }
}

/// A readback (`r`, or a reconnect) found another shurectl holding the
/// device. Never read, it waits as the startup readback does
/// (`App::waiting_for_device`): no controls, and the live poll reads the
/// device once it is free. Otherwise the settings read before still show,
/// unread, and `busy` goes to `recover_from_failure()`.
fn wait_if_never_read(app: &mut App, busy: anyhow::Error) -> Result<()> {
    if !app.settings_never_read {
        keep_read_settings_unread(app);
        return Err(busy);
    }
    app.waiting_for_device = true;
    app.set_ok(WAITING_FOR_DEVICE);
    Ok(())
}

/// How often the event loop checks that the device is still plugged in.
const PRESENCE_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// Status-bar wording for a lost device, shared by the poll and failed commands.
const RECONNECT_HINT: &str = "it reconnects automatically when plugged back in.";

/// `RECONNECT_HINT` for a write or read that found the old handle dead. Not
/// "when plugged back in": it may still be plugged in (replugged unseen, or
/// unopenable), and the OS device list can lag an unplug, so it can't tell.
const LOST_HINT: &str = "it reconnects automatically.";

/// Status-bar note after a failed write whose device was then read again.
const READ_BACK_NOTE: &str = "Settings read back from the device.";

/// The end of every busy status (`busy_status()`): the values shown count as
/// unread until `r`. A one-shot run says to try again instead.
const BUSY_HINT: &str = "Press r to retry.";

/// After a write that landed and a read after it that failed, before the
/// cause: the values shown count as unread until `r`.
const LANDED_HINT: &str = " — press r to retry.";

/// `LANDED_HINT` when that read was busy and Mute shows OFF over a Muted. Short
/// enough for a mode switch's note to fit an 80-column status bar with it.
const LANDED_MUTE_HINT: &str = " — mute shown OFF, press r.";

/// The part of a busy write's or `r`'s status that says Mute shows OFF over a
/// Muted, which may be stale.
const BUSY_MUTE_OFF: &str = "mute shown OFF";

/// The status after another shurectl kept the device for the whole wait. It
/// fits one 80-column status bar, so `BUSY_HINT` always shows.
fn busy_status(what: &str) -> String {
    format!("{}: {what}. {BUSY_HINT}", device::Busy)
}

/// Status-bar note for a mute nothing could read back (`recover_from_failure()`).
const MUTE_UNKNOWN_NOTE: &str = "Mute state unknown, shown as OFF.";

/// What one presence poll does.
#[derive(Debug, PartialEq)]
enum PollStep {
    Nothing,
    MarkDisconnected,
    /// The device is back but was not seen on the previous poll: give it one
    /// more interval to boot before reading its state.
    WaitForBoot,
    Reconnect,
}

/// Decide a presence poll from whether the app thinks the device is connected,
/// whether it is plugged in now, and whether the previous poll already saw it
/// plugged back in. Seen back and now gone again (one that couldn't be
/// opened, then unplugged) is marked disconnected anew, so the status says it
/// was unplugged rather than that it is retrying. The picker acts only on
/// `Reconnect`.
fn poll_step(connected: bool, present: bool, seen_back: bool) -> PollStep {
    match (connected, present) {
        (true, true) => PollStep::Nothing,
        (false, false) if seen_back => PollStep::MarkDisconnected,
        (false, false) => PollStep::Nothing,
        (true, false) => PollStep::MarkDisconnected,
        (false, true) if seen_back => PollStep::Reconnect,
        (false, true) => PollStep::WaitForBoot,
    }
}

/// Check that the device is still plugged in, from the OS device list, and
/// reconnect it once it is back. Runs alongside `r`, which does the same on
/// demand. A failed reconnect is retried on the next poll while the device is
/// present and still marked disconnected.
fn poll_presence(app: &mut App, device: &mut Option<ShureDevice>, seen_back: &mut bool) {
    let Some(dev) = device.as_ref() else {
        return; // demo mode
    };
    // A failed enumeration says nothing about the device; try again next poll.
    let Ok(present) = dev.is_present() else {
        return;
    };
    // A failing reopen was present when it failed, even if no poll saw it.
    let seen = *seen_back || app.reopen_failing;
    match poll_step(app.device_connected, present, seen) {
        // A mute sent while it was only shown as lost landed, and then it was
        // unplugged: a replug can unmute it, so that mute is no longer known.
        PollStep::Nothing if !present && app.device_state.muted => {
            mark_disconnected(app, dev.model, RECONNECT_HINT);
        }
        PollStep::Nothing | PollStep::WaitForBoot => {}
        // The OS device list no longer has it: unplugged.
        PollStep::MarkDisconnected => mark_disconnected(app, dev.model, RECONNECT_HINT),
        PollStep::Reconnect => apply_action(app, device, DeviceAction::Reconnect, None),
    }
    *seen_back = present && !app.device_connected;
}

/// Show the device as lost, found by a poll rather than a command, with
/// `lost_hint()`'s hint.
fn mark_disconnected(app: &mut App, model: DeviceModel, hint: &str) {
    forget_on_loss(app);
    app.set_err(format!("{} disconnected — {hint}", model.display_name()));
}

/// The device is lost. It may have been replugged with nothing noticing,
/// which can unmute the mic (MVX2U Gen 2, 3 of 3 tries, 2026-11-20;
/// unconfirmed on other models), so whatever the screen held, Mute shows OFF,
/// never Muted over a live mic. The other settings were read before the loss
/// and stay as they are: writes other than mute are then refused before
/// anything is sent (`refused_while_disconnected()`), and `s` still saves them,
/// unless they already count as unread, as after a Factory Reset. Every way
/// back reads everything (`reload_state()`) before the live poll runs, so the
/// poll never meets the unconfirmed mute without the settings unread
/// (`poll_live()`). Pending Factory Reset and preset load confirmations close
/// too (`close_prompts()`).
fn forget_on_loss(app: &mut App) {
    app.device_connected = false;
    // A new loss: the status no longer says a reopen is failing.
    app.reopen_failing = false;
    app.device_state.muted = false;
    app.mute_unconfirmed = Some(false);
    // Pending confirmations can't fire while disconnected and must not stay
    // armed across an automatic reconnect, where the status bar no longer
    // warns and the reconnected device's settings may have changed.
    close_prompts(app);
    // It may be being updated (the notice says to connect it to a phone): no
    // update shows now, so the notice closes, or it would reopen by itself
    // at the reconnect, and focus leaves the Firmware row.
    app.settle_firmware();
}

/// The hint for a lost device: "when plugged back in" only when the OS
/// device list no longer has it. Still listed, it may have been replugged
/// unseen or be one that can't be opened, or the list may lag the unplug; so
/// that, or a list that can't be read, gets the hint that is never wrong.
fn lost_hint(device: Option<&ShureDevice>) -> &'static str {
    match device.map(ShureDevice::is_present) {
        Some(Ok(false)) => RECONNECT_HINT,
        Some(Ok(true) | Err(_)) | None => LOST_HINT,
    }
}

/// How often the event loop reads what a script can change (`poll_live()`).
const LIVE_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// Read mute, mode, gain and the monitor levels (`read_live()`) and show any
/// change, so one made elsewhere shows without `r`: the mic's own mute
/// button, `shurectl --gain` from a Stream Deck, or MOTIV. Otherwise the next
/// arrow key would step from a stale value and jump the level. A value the
/// device gives no usable answer for stays as shown; the next poll asks again.
/// A mode change re-reads everything, since it changes which controls apply
/// (and on the MV7 resets EQ and compressor). A HID failure marks the device
/// disconnected, as the presence poll does. Skipped in demo mode, while
/// disconnected, and while another shurectl holds the device (it never waits
/// for the lock); it runs while the settings are unread too, since mute can be
/// written then and the screen should show the mic's real state. When the
/// first readback found the device busy (`App::waiting_for_device`), it reads
/// everything instead, once the device is free. Returns what it read, `None`
/// when it read nothing (skipped, or the read failed).
fn poll_live(app: &mut App, device: &Option<ShureDevice>) -> Option<Live> {
    let Some(dev) = device.as_ref() else {
        return None; // demo mode
    };
    if !app.device_connected {
        return None;
    }
    // Another shurectl holds the device: skip this turn rather than wait for
    // it, which would stall keys and the screen for every poll it holds on
    // through. The reads below nest inside this guard and don't wait.
    let Ok(_turn) = dev.exclusive_now() else {
        return None;
    };
    // The first readback found the device busy, and now it is free: read
    // everything, as at startup. The readback nests inside this guard.
    if app.is_waiting_for_device() {
        load_initial_state(app, Some(dev));
        return None;
    }
    // While the settings are unread only mute is read: the rest would read as
    // changes from defaults, and a GET the readback found unanswered would
    // cost every poll a timeout.
    let announce = !app.state_unread;
    let read = if announce {
        dev.read_live()
    } else {
        dev.read_mute().map(|muted| Live {
            muted,
            ..Live::default()
        })
    };
    let live = match read {
        Ok(live) => live,
        Err(e) if is_disconnect(&e) => {
            mark_disconnected(app, dev.model, lost_hint(Some(dev)));
            return None;
        }
        // Anything else leaves the values unknown for now, not changed.
        Err(_) => return None,
    };
    // A mute shown OFF only because nothing could read it: this answer is
    // its readback, not a change made on the device.
    let mute_readback = live.muted.and_then(|_| app.mute_unconfirmed.take());
    let model = app.device_model;
    let state = &mut app.device_state;
    // What the screen showed, to name each change against once the values
    // are in, from this poll or from the re-read a mode change causes.
    let (muted_before, mode_before) = (state.muted, state.mode);
    // Whether a Factory Reset waited for Enter: a mode change closes the
    // prompt before the status is written, and the status still says so.
    let reset_was_armed = app.confirming_factory_reset;
    let auto_level_before = (state.auto_position, state.auto_tone);
    let levels_before = (
        state.gain_tenths,
        model.monitor_mix_as_stored(state.monitor_mix),
        state.playback_mix,
    );
    if let Some(muted) = live.muted {
        state.muted = muted;
    }
    if let Some(mode) = live.mode {
        state.mode = mode;
    }
    // In Auto Level the device sets its own gain, which some models may
    // report as it moves: kept, but not announced. The MVX2U Gen 2, MV6 Gen 2
    // and MV7+ report their Manual gain instead (tested 2026-10-28 and
    // 2026-10-31; the MV7+ reported by mike-callahan 2026-10-31); on the
    // others a switch to Manual re-reads it (`resync_after_mode()`).
    if let Some(gain) = live.gain_tenths {
        state.gain_tenths = gain;
    }
    if let Some(mix) = live.monitor_mix.filter(|mix| *mix != levels_before.1) {
        state.monitor_mix = mix;
    }
    if let Some(mix) = live.playback_mix {
        state.playback_mix = mix;
    }
    // The MV7 only: a Mic Position or Tone changed in MOTIV, so the next
    // Position or Tone key doesn't write the other one's old value back.
    if let Some((position, tone)) = live.auto_level {
        (state.auto_position, state.auto_tone) = (position, tone);
    }
    if announce && app.device_state.mode != mode_before {
        // The device's settings changed underneath, and the status bar is about
        // to announce the mode change (or mark the settings unread if the
        // re-read fails): neither confirmation should stay open.
        close_prompts(app);
        // A mode changed elsewhere changes which controls apply (and on the
        // MV7 resets EQ and compressor): read everything again. The status
        // then names the re-read's values, which are what the screen shows.
        if let Err(e) = reload_state(app, dev) {
            if is_disconnect(&e) {
                mark_disconnected(app, dev.model, lost_hint(Some(dev)));
                return None;
            }
            // The other values came from before the failed readback, so only
            // the mode, which caused it, is announced. The device is still
            // here, so the closed prompt needs no hold-back later: that's for
            // a prompt losing the device closed (`close_prompts()`).
            app.prompt_closed_by_device = false;
            app.state_unread = true;
            app.settle_focus();
            // The hint and the setting that couldn't be read go first, to fit
            // an 80-column status bar.
            app.set_err(format!(
                "{} {}. {} (changed on the device).",
                unread_hint(app),
                readback_cause(&e.to_string()),
                mode_line(app.device_state.mode)
            ));
            return Some(live);
        }
    }
    let state = &app.device_state;
    // An OFF that replaced an ON is named too: until now it was a guess.
    if let Some(was_on) = mute_readback
        && (was_on || state.muted != muted_before)
    {
        // Mute is unconfirmed only while the settings are unread, so the poll
        // read mute alone. The hint goes first, to fit an 80-column bar.
        debug_assert!(app.state_unread);
        let muted = if state.muted { "ON" } else { "OFF" };
        app.settle_focus();
        app.set_err(format!("{} Mute read: {muted}.", unread_hint(app)));
        return Some(live);
    }
    let mut changed = Vec::new();
    if state.muted != muted_before {
        changed.push(mute_line(state.muted));
    }
    if announce {
        if state.mode != mode_before {
            changed.push(mode_line(state.mode));
        }
        if state.mode == InputMode::Manual && state.gain_tenths != levels_before.0 {
            changed.push(gain_line(state.gain_tenths));
        }
        if model.monitor_mix_as_stored(state.monitor_mix) != levels_before.1 {
            changed.push(monitor_mix_line(model, state.monitor_mix));
        }
        if state.playback_mix != levels_before.2 {
            changed.push(playback_mix_line(state.playback_mix));
        }
        // Named only when Auto Level was on already: entering it is the
        // mode's change.
        if state.mode == InputMode::Auto && mode_before == InputMode::Auto {
            if state.auto_position != auto_level_before.0 {
                changed.push(position_line(state.auto_position));
            }
            if state.auto_tone != auto_level_before.1 {
                changed.push(tone_line(state.auto_tone));
            }
        }
    }
    app.settle_focus();
    if !changed.is_empty() {
        // The announcement replaces the Factory Reset warning, so the prompt
        // closes with it: Enter must not confirm what the status bar no
        // longer asks (#230). The preset load box keeps its own prompt on
        // screen and lists the changed values, so it stays open. The device
        // is still here, so no key is held back (`close_prompts()`).
        app.confirming_factory_reset = false;
        let cancelled = if reset_was_armed {
            ". Factory reset cancelled."
        } else {
            ""
        };
        app.set_ok(format!(
            "{} (changed on the device){cancelled}",
            changed.join(", ")
        ));
        note_unread(app);
    }
    Some(live)
}

fn position_line(position: protocol::MicPosition) -> String {
    format!("Mic Position → {position}")
}

fn tone_line(tone: protocol::AutoTone) -> String {
    format!("Tone → {tone}")
}

fn mute_line(muted: bool) -> String {
    format!("Mute → {}", if muted { "ON" } else { "OFF" })
}

fn mode_line(mode: InputMode) -> String {
    format!("Mode → {mode}")
}

fn gain_line(gain_tenths: u16) -> String {
    format!("Gain → {}", format_gain(gain_tenths))
}

/// Monitor Mix is one balance on the MVX2U Gen 1 and MV7, the Mic Level elsewhere.
fn monitor_mix_line(model: DeviceModel, mix: u8) -> String {
    if model.has_playback_mix() {
        format!("Mic Level → {mix}%")
    } else {
        format!("Monitor Mix → {mix}%")
    }
}

fn playback_mix_line(mix: u8) -> String {
    format!("Playback Level → {mix}%")
}

/// While the settings are unread, keep saying so after a mute, which still
/// goes through then: the rest of the screen isn't the device's. The TUI's
/// status bar only; the CLI prints the plain line.
fn note_unread(app: &mut App) {
    if app.state_unread && !app.status_is_error {
        let done = app.status_message.trim_end_matches('.').to_string();
        app.set_err(format!("{done}. {}", unread_hint(app)));
    }
}

/// The "press r" hint while the settings are unread. While keys meant for
/// what losing the device closed are held back (`App::input_cut_short`), or a name
/// is being edited, `r` doesn't refresh (it is held back, or typed into the
/// name), so Esc comes first, as in `never_read_status()`.
fn unread_hint(app: &App) -> &'static str {
    if app.input_cut_short || app.editing_name() {
        // `STATE_UNREAD_HINT` with Esc first.
        "Settings not read yet — press Esc, then r to retry."
    } else {
        STATE_UNREAD_HINT
    }
}

/// Status-bar suffix for optional settings a readback couldn't read, so they
/// can be seen and reported without writing to the terminal.
fn skipped_note(skipped: &[String]) -> String {
    match skipped {
        [] => String::new(),
        [only] => format!(" Couldn't read {only}."),
        [first, ..] => format!(" Couldn't read {} settings, first {first}.", skipped.len()),
    }
}

/// The status after a full readback, `read`, and the optional settings it
/// skipped. The first one after a preset load that stopped partway says so
/// first, as an error: it is what shows whether the load changed anything.
fn set_read_status(app: &mut App, read: &str, skipped: &[String]) {
    let skipped = skipped_note(skipped);
    match app.load_note.take() {
        Some(note) => app.set_err(format!("{note} {read}{skipped}")),
        None => app.set_ok(format!("{read}{skipped}")),
    }
}

/// `e`, a failed readback's error, after a hint that already says settings
/// couldn't be read: without repeating it, the setting's name fits an
/// 80-column status bar.
fn readback_cause(e: &str) -> &str {
    e.strip_prefix("Couldn't read ").unwrap_or(e)
}

/// Carry the settings `read` can't hold over from the `shown` state, rather
/// than show, save or write back their defaults: the MV7 reports Mic Position
/// and Tone only in Auto Level, as part of its mode, and the MV7+ never
/// reports its LED pulsing theme.
fn keep_unreported(
    shown: &protocol::DeviceState,
    read: &mut protocol::DeviceState,
    model: DeviceModel,
) {
    match model {
        DeviceModel::Mv7 => {
            if read.mode == InputMode::Manual {
                (read.auto_position, read.auto_tone) = (shown.auto_position, shown.auto_tone);
                read.auto_level_known = shown.auto_level_known;
            }
        }
        DeviceModel::Mv7Plus => read.led_pulsing_theme = shown.led_pulsing_theme,
        DeviceModel::Mvx2u | DeviceModel::Mvx2uGen2 | DeviceModel::Mv6 | DeviceModel::Mv6Gen2 => {}
    }
}

/// Replace the app's state with a full readback from the device. Returns the
/// optional settings it couldn't read, for the caller's status message. If
/// the readback fails, the app's state is left as it was.
fn reload_state(app: &mut App, dev: &ShureDevice) -> Result<Vec<String>> {
    let mut readback = dev.get_state()?;
    keep_unreported(&app.device_state, &mut readback.state, dev.model);
    app.device_state = readback.state;
    app.mute_unconfirmed = None;
    app.reopen_failing = false;
    app.unread_gets = readback.skipped_gets;
    app.state_unread = false;
    app.settings_never_read = false;
    app.never_read_answered = false;
    app.never_read_firmware = None;
    app.waiting_for_device = false;
    // The full screen is back, so typing goes to its controls again.
    app.input_cut_short = false;
    app.prompt_closed_by_device = false;
    app.device_state.serial_number = dev.serial_number.clone();
    app.load_note = None;
    if let Some(load) = app.load_cut_short.take() {
        let note = load.note(&app.device_state, !app.playback_unread(), dev.model);
        if note.is_some() {
            app.partly_loaded = Some(load);
        }
        app.load_note = note;
    }
    Ok(readback.skipped)
}

/// The MV7 stores mode, mic position and tone as one setting, and changing it
/// changes other state too: entering Auto Level resets EQ and compressor, and
/// leaving it reports a new gain. Re-read the whole state afterwards so the UI
/// shows what the mic actually has. No-op for other models and in demo mode.
fn resync_mv7_state(app: &mut App, device: &Option<ShureDevice>) -> Result<()> {
    match device {
        Some(dev) => match dev.model {
            DeviceModel::Mv7 => {
                let skipped = reload_state(app, dev)?;
                // Keep the caller's message ("Mode → …") and add the note to it.
                let note = skipped_note(&skipped);
                if !note.is_empty() && !app.status_message.ends_with('.') {
                    app.status_message.push('.');
                }
                app.status_message.push_str(&note);
                Ok(())
            }
            DeviceModel::Mvx2u
            | DeviceModel::Mvx2uGen2
            | DeviceModel::Mv6
            | DeviceModel::Mv6Gen2
            | DeviceModel::Mv7Plus => Ok(()),
        },
        None => Ok(()),
    }
}

/// After a switch to `mode` (a key, a click or `--mode`), re-read what it may
/// have made stale: everything on the MV7 (`resync_mv7_state()`), and on the
/// MVX2U Gen 1 and MV6 the gain after a switch to Manual. Their gain read in
/// Auto is unconfirmed and may be Auto's moving gain, kept by the live poll or
/// a readback, and the first arrow key in Manual would step from it: a jump of
/// up to the whole range. Also unconfirmed: whether they report the Manual
/// gain straight after the mode SET's acks. A changed gain is added to the
/// status. Unanswered, the settings are marked unread, so nothing steps from
/// the old gain until a readback, but the mode switch, which landed, isn't
/// reported as failed. The MVX2U Gen 2 and MV6 Gen 2 keep their Manual gain
/// through Auto (20 dB before and after, tested on both 2026-10-23) and report
/// it in Auto (tested 2026-10-28 and 2026-10-31), and so does the MV7+
/// (firmware 1.6.0.1, reported by mike-callahan 2026-10-31), so the gain shown
/// is already the one to step from. No-op in demo mode.
fn resync_after_mode(app: &mut App, device: &Option<ShureDevice>, mode: InputMode) -> Result<()> {
    let Some(dev) = device.as_ref() else {
        return Ok(());
    };
    match dev.model {
        DeviceModel::Mv7 => resync_mv7_state(app, device),
        DeviceModel::Mvx2u | DeviceModel::Mv6 if mode == InputMode::Manual => {
            match dev.read_gain()? {
                Some(gain_tenths) if gain_tenths != app.device_state.gain_tenths => {
                    app.device_state.gain_tenths = gain_tenths;
                    let done = app.status_message.trim_end_matches('.').to_string();
                    app.set_ok(format!("{done}, {}", gain_line(gain_tenths)));
                }
                Some(_) => {}
                None => app.state_unread = true,
            }
            Ok(())
        }
        DeviceModel::Mvx2u
        | DeviceModel::Mv6
        | DeviceModel::Mvx2uGen2
        | DeviceModel::Mv6Gen2
        | DeviceModel::Mv7Plus => Ok(()),
    }
}

fn send_if_connected<T: Default, F>(device: &Option<ShureDevice>, f: F) -> Result<T>
where
    F: FnOnce(&ShureDevice) -> Result<T>,
{
    match device {
        Some(dev) => f(dev),
        None => Ok(T::default()),
    }
}

/// Status suffix naming the settings a preset load could not write.
fn refused_note(refused: &[String]) -> String {
    if refused.is_empty() {
        String::new()
    } else {
        format!(" The MV7 refused: {}.", refused.join(", "))
    }
}

/// Status suffix for a saved Mute Button or Limiter the load left alone
/// because the device's couldn't be read (`PresetSlot::apply_to_device_state()`).
/// `limiter_unread` is the load's own word: the MV7's reads the mic itself, so
/// one shown as unread may have loaded, and the other way round.
fn unread_note(
    slot: &PresetSlot,
    state: &protocol::DeviceState,
    limiter_unread: bool,
    model: DeviceModel,
) -> String {
    let mut note = String::new();
    if model.has_mute_button()
        && slot.mute_btn_disabled.is_some()
        && state.mute_btn_disabled.is_none()
    {
        note.push_str(&match state.mute_button_needs_firmware(model) {
            Some(firmware) => format!(" Mute Button not loaded: it needs firmware {firmware}+."),
            None => app::not_loaded("Mute Button"),
        });
    }
    if slot.limiter_enabled.is_some() && limiter_unread {
        note.push_str(&app::not_loaded("Limiter"));
    }
    note
}

/// Writes a preset's Playback Level when it saved one. A preset's 0 means "not
/// saved", so the shown level (possibly stale, or 0 if it was never read and
/// would silence playback) is never written in its place.
fn write_playback_level(
    d: &ShureDevice,
    slot: &PresetSlot,
    state: &protocol::DeviceState,
) -> Result<()> {
    if slot.playback_mix > 0 {
        d.set_mv7_playback_mix(state.playback_mix)?;
    }
    Ok(())
}

/// Writes a preset's Mute Button when it saved one and the device's was read
/// (`unread_note()` says when it wasn't).
fn write_mute_button(
    d: &ShureDevice,
    slot: &PresetSlot,
    state: &protocol::DeviceState,
) -> Result<()> {
    if let (Some(_), Some(disabled)) = (slot.mute_btn_disabled, state.mute_btn_disabled) {
        d.set_mv6_mute_btn_disable(disabled)?;
    }
    Ok(())
}

/// Send `slot`'s settings to the device, as `apply_preset_to_state()` put them
/// in `state`. Skipped: settings the preset didn't save (from a model without
/// them), which the device keeps rather than get the shown state's copy, which
/// may be stale; Monitor Mix when `write_monitor_mix` is false (the preset's was
/// of the other kind); and a Playback Level of 0 (see `write_playback_level()`).
/// Returns the settings the device refused; only the MV7 refuses any, and it
/// is sent only the settings that differ (`ShureDevice::load_mv7_preset()`).
fn apply_preset_to_device(
    device: &Option<ShureDevice>,
    slot: &PresetSlot,
    state: &protocol::DeviceState,
    model: DeviceModel,
    write_monitor_mix: bool,
) -> Result<device::LoadOutcome> {
    send_if_connected(device, |d| match model {
        // Built on the mic's own fresh readback, so an unsaved setting keeps its value.
        DeviceModel::Mv7 => d.load_mv7_preset(
            |target| {
                keep_unreported(state, target, model);
                apply_preset_to_state(slot, target, model);
            },
            write_monitor_mix,
        ),
        DeviceModel::Mvx2u
        | DeviceModel::Mvx2uGen2
        | DeviceModel::Mv6
        | DeviceModel::Mv6Gen2
        | DeviceModel::Mv7Plus => apply_binary_preset(d, slot, state, model, write_monitor_mix)
            .map(|()| device::LoadOutcome {
                refused: Vec::new(),
                limiter_unread: state.limiter_enabled.is_none(),
            }),
    })
}

/// `apply_preset_to_device()` for the binary models.
fn apply_binary_preset(
    d: &ShureDevice,
    slot: &PresetSlot,
    state: &protocol::DeviceState,
    model: DeviceModel,
    write_monitor_mix: bool,
) -> Result<()> {
    // One exchange for the whole load: another shurectl waiting can't come
    // between the Gain Lock unlock and re-lock, and a busy device stops the
    // load before its first write, not after the unlock.
    let _exclusive = d.exclusive()?;
    d.set_mode(
        state.mode == InputMode::Auto,
        state.auto_position,
        state.auto_tone,
    )?;
    // Order: mode → gain → HPF. Mute is live state, which a preset leaves alone.
    // A gain-locked device ignores gain writes (tested on the MV6, MV6 Gen 2
    // and MVX2U Gen 2, 2026-10-10), so unlock, write the gain, then lock
    // straight away so a later failed write can't leave the device unlocked
    // behind a locked UI. A preset without Gain Lock re-locks to the shown
    // state's setting.
    if model.has_gain_lock() {
        d.set_mv6_gain_lock(false)?;
    }
    d.set_gain(state.gain_tenths)?;
    if model.has_gain_lock() {
        d.set_mv6_gain_lock(state.mv6_gain_locked)?;
    }
    if model.has_hpf() && slot.hpf.is_some() {
        d.set_hpf(&state.hpf)?;
    }
    match model {
        DeviceModel::Mvx2u => {
            if slot.auto_position.is_some() {
                d.set_auto_position(state.auto_position, state.auto_tone)?;
            }
            if slot.auto_tone.is_some() {
                d.set_auto_tone(state.auto_position, state.auto_tone)?;
            }
            if slot.auto_gain.is_some() {
                d.set_auto_gain(&state.auto_gain)?;
            }
            if slot.phantom_power.is_some() {
                d.set_phantom(state.phantom_power)?;
            }
            write_limiter_and_compressor(d, slot, state)?;
            if slot.eq_enabled.is_some() {
                d.set_eq_enable(state.eq_enabled)?;
            }
            write_eq_bands(d, slot, state, true)?;
        }
        DeviceModel::Mvx2uGen2 => {
            if slot.phantom_power.is_some() {
                d.set_phantom(state.phantom_power)?;
            }
            write_playback_level(d, slot, state)?;
            write_limiter_and_compressor(d, slot, state)?;
            write_voice_settings(d, slot, state)?;
            write_eq_bands(d, slot, state, false)?;
        }
        DeviceModel::Mv6 => write_mv6_settings(d, slot, state)?,
        DeviceModel::Mv6Gen2 => {
            write_mv6_settings(d, slot, state)?;
            if slot.auto_gain.is_some() {
                d.set_auto_gain(&state.auto_gain)?;
            }
            if slot.adaptation_rate_fast.is_some() {
                d.set_adaptation_rate(state.adaptation_rate_fast)?;
            }
            if slot.denoiser_level.is_some() {
                d.set_denoiser_level(state.denoiser_level)?;
            }
            write_eq_bands(d, slot, state, false)?;
            if slot.tone_advanced.is_some() {
                d.set_tone_mode(state.tone_advanced)?;
            }
        }
        DeviceModel::Mv7 => {
            anyhow::bail!("The MV7 loads presets through ShureDevice::load_mv7_preset()")
        }
        DeviceModel::Mv7Plus => {
            write_voice_settings(d, slot, state)?;
            write_mute_button(d, slot, state)?;
            write_limiter_and_compressor(d, slot, state)?;
            write_playback_level(d, slot, state)?;
            write_mv7_plus_reverb_and_led(d, slot, state)?;
        }
    }
    if write_monitor_mix {
        d.set_monitor_mix(state.monitor_mix)?;
    }
    Ok(())
}

/// The MV6 settings the MV6 Gen 2 shares: Denoiser, Popper Stopper, Tone,
/// Mute Button and Playback Level, where the preset saved them.
fn write_mv6_settings(
    d: &ShureDevice,
    slot: &PresetSlot,
    state: &protocol::DeviceState,
) -> Result<()> {
    write_voice_settings(d, slot, state)?;
    write_mute_button(d, slot, state)?;
    write_playback_level(d, slot, state)
}

/// Limiter and Compressor, where the preset saved them.
fn write_limiter_and_compressor(
    d: &ShureDevice,
    slot: &PresetSlot,
    state: &protocol::DeviceState,
) -> Result<()> {
    if let (Some(_), Some(enabled)) = (slot.limiter_enabled, state.limiter_enabled) {
        d.set_limiter(enabled)?;
    }
    if slot.compressor.is_some() {
        d.set_compressor(&state.compressor)?;
    }
    Ok(())
}

/// Denoiser, Popper Stopper and Tone, where the preset saved them.
fn write_voice_settings(
    d: &ShureDevice,
    slot: &PresetSlot,
    state: &protocol::DeviceState,
) -> Result<()> {
    if slot.denoiser_enabled.is_some() {
        d.set_mv6_denoiser(state.denoiser_enabled)?;
    }
    if slot.popper_stopper_enabled.is_some() {
        d.set_mv6_popper_stopper(state.popper_stopper_enabled)?;
    }
    if slot.tone.is_some() {
        d.set_mv6_tone(state.tone)?;
    }
    Ok(())
}

/// MV7+ Reverb and LED settings, each written only where the preset saved it,
/// so a hand-edited partial preset writes every field it sets and leaves the
/// rest alone on the device.
fn write_mv7_plus_reverb_and_led(
    d: &ShureDevice,
    slot: &PresetSlot,
    state: &protocol::DeviceState,
) -> Result<()> {
    if slot.reverb_on_output.is_some() {
        d.set_mv7_reverb_output(state.reverb_on_output)?;
    }
    if slot.reverb_monitoring.is_some() {
        d.set_mv7_reverb_monitor(state.reverb_monitoring)?;
    }
    if slot.reverb_type.is_some() {
        d.set_mv7_reverb_type(&state.reverb_type)?;
    }
    if slot.reverb_intensity.is_some() {
        d.set_mv7_reverb_intensity(state.reverb_intensity)?;
    }
    if slot.led_behavior.is_some() {
        d.set_mv7_led_behavior(state.led_behavior)?;
    }
    if slot.led_brightness.is_some() {
        d.set_mv7_led_brightness(state.led_brightness)?;
    }
    if slot.led_live_theme.is_some() {
        d.set_mv7_led_live_theme(state.led_live_theme)?;
    }
    if slot.led_solid_theme.is_some() {
        d.set_mv7_led_solid_theme(state.led_solid_theme)?;
    }
    if let (Some(_), Some(theme)) = (slot.led_pulsing_theme, state.led_pulsing_theme) {
        d.set_mv7_led_pulsing_theme(theme)?;
    }
    if slot.led_solid_rgb.is_some() {
        d.set_mv7_led_solid_color(state.led_solid_rgb)?;
    }
    if slot.led_pulsing_rgb.is_some() {
        d.set_mv7_led_pulsing_color(state.led_pulsing_rgb)?;
    }
    if slot.led_live_edge_rgb.is_some() {
        d.set_mv7_led_live_edge(state.led_live_edge_rgb)?;
    }
    if slot.led_live_middle_rgb.is_some() {
        d.set_mv7_led_live_middle(state.led_live_middle_rgb)?;
    }
    if slot.led_live_interior_rgb.is_some() {
        d.set_mv7_led_live_interior(state.led_live_interior_rgb)?;
    }
    Ok(())
}

/// The five EQ bands' gains, and on a model with per-band switches (the MVX2U
/// Gen 1, `band_switches`) each band's switch where the preset saved one. Other
/// models have no switch address, so it is never sent to them, even from a Gen 1
/// preset or an older file that holds switches.
fn write_eq_bands(
    d: &ShureDevice,
    slot: &PresetSlot,
    state: &protocol::DeviceState,
    band_switches: bool,
) -> Result<()> {
    let Some(saved) = &slot.eq_bands else {
        return Ok(());
    };
    for (band, (eq, saved)) in state.eq_bands.iter().zip(saved).enumerate() {
        if band_switches && saved.enabled.is_some() {
            d.set_eq_band_enable(band, eq.enabled)?;
        }
        d.set_eq_band_gain(band, eq.gain_db)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fake_hid::FakeDevice;
    use protocol::{DeviceState, EqBand, EqPreset};

    const MODELS: [DeviceModel; 6] = [
        DeviceModel::Mvx2u,
        DeviceModel::Mvx2uGen2,
        DeviceModel::Mv6,
        DeviceModel::Mv6Gen2,
        DeviceModel::Mv7,
        DeviceModel::Mv7Plus,
    ];

    #[test]
    fn a_failed_write_is_undone_only_when_it_clearly_did_not_land() {
        let before = DeviceState::default();
        let shown = DeviceState {
            muted: true,
            ..before.clone()
        };
        let mut app = App {
            device_state: shown.clone(),
            ..App::default()
        };
        let mute = DeviceAction::SetMute(true);

        // The MV7 rejected it: the old value is certain.
        let rejected = anyhow::Error::from(device::Rejected("rejected".into()));
        recover_from_failure(&mut app, &None, &mute, Some(before.clone()), &rejected);
        assert!(!app.device_state.muted);
        assert!(!app.state_unread);

        // Unplugged: the write never reached it.
        app.device_state = shown.clone();
        let gone = anyhow::Error::from(device::Disconnected("gone".into()));
        recover_from_failure(&mut app, &None, &mute, Some(before.clone()), &gone);
        assert!(!app.device_state.muted);
        assert!(!app.device_connected);

        // No reply: the mic may have taken it, so nothing is assumed.
        app.device_connected = true;
        app.device_state = shown.clone();
        let timeout = anyhow::anyhow!("No reply from the MV7");
        recover_from_failure(&mut app, &None, &mute, Some(before.clone()), &timeout);
        assert!(app.state_unread, "writes wait for a readback");
        assert!(app.status_message.contains(STATE_UNREAD_HINT));

        // With the device still there, it is read back instead.
        let fake = FakeDevice::new(DeviceModel::Mv6Gen2);
        let mut app = App {
            device_model: DeviceModel::Mv6Gen2,
            device_state: shown,
            ..App::default()
        };
        recover_from_failure(&mut app, &Some(fake.open()), &mute, Some(before), &timeout);
        assert!(!app.device_state.muted);
        assert!(!app.state_unread);
        assert!(app.status_message.contains("read back"));
    }

    /// What a load that stopped partway left is said once the device is read,
    /// whole on an 80-column status bar, and not when it changed nothing.
    #[test]
    fn a_partly_loaded_preset_is_named_once_read() {
        for model in MODELS {
            let before = FakeDevice::seed_state(model);
            let load = |gain_lock_saved| app::LoadCutShort {
                before: before.clone(),
                playback_read: true,
                was_locked: false,
                locks_gain: true,
                gain_lock_saved,
            };
            let note = |now: &DeviceState| load(true).note(now, true, model);
            // A mute or an unreadable theme isn't the load's doing.
            let unchanged = DeviceState {
                mv6_gain_locked: before.mv6_gain_locked,
                muted: !before.muted,
                led_pulsing_theme: None,
                ..before.clone()
            };
            assert_eq!(note(&unchanged), None, "{model:?}");
            let now = DeviceState {
                gain_tenths: before.gain_tenths + 15,
                mv6_gain_locked: false,
                ..before.clone()
            };
            let note = note(&now).expect("the gain changed");
            assert!(note.chars().count() <= STATUS_FIT, "{note}");
            assert_eq!(note.contains("Gain Lock is off"), model.has_gain_lock());
            // Loading a preset that didn't save Gain Lock again leaves it off.
            let note = load(false).note(&now, true, model).expect("changed");
            assert!(note.chars().count() <= STATUS_FIT, "{note}");
            assert_eq!(
                note.contains("then turn Gain Lock on"),
                model.has_gain_lock()
            );
            // Switched on since the first load that failed, the lock is all a
            // retry took away.
            let retry = app::LoadCutShort {
                was_locked: true,
                gain_lock_saved: false,
                ..load(true)
            };
            assert!(!retry.before.mv6_gain_locked);
            let note = retry.note(&before, true, model);
            assert_eq!(note.is_some(), model.has_gain_lock(), "{note:?}");
        }
    }

    /// The setting's name shows on an 80-column status bar when an `r` or a
    /// reconnect can't read it.
    #[test]
    fn a_failed_read_names_its_setting_within_80_columns() {
        let app = App::default();
        for (error, setting) in [
            (
                "Couldn't read Gain: no usable reply at feature 0x01 0x02",
                "Gain:",
            ),
            (
                "Couldn't read LED Live Interior Color: no usable reply",
                "Color:",
            ),
            (
                "Couldn't read 2 settings, first Gain: no usable reply",
                "Gain:",
            ),
        ] {
            let status = never_read_status(&app, &error);
            let end = status.find(setting).map(|at| at + setting.len());
            assert!(end.is_some_and(|end| end <= STATUS_FIT), "{status}");
        }
        let status = format!(
            "State refreshed from device.{}",
            skipped_note(&["Playback Level: no usable reply".into()])
        );
        let end = status.find("Level:").map(|at| at + "Level:".len());
        assert!(end.is_some_and(|end| end <= STATUS_FIT), "{status}");
    }

    #[test]
    fn a_preset_load_that_stops_partway_is_not_rolled_back() {
        // Mute and gain may already have landed; the state is unknown.
        let loaded = DeviceState {
            gain_tenths: 300,
            ..DeviceState::default()
        };
        let mut app = App {
            device_state: loaded.clone(),
            ..App::default()
        };
        let gone = anyhow::Error::from(device::Disconnected("gone".into()));
        recover_from_failure(
            &mut app,
            &None,
            &DeviceAction::LoadPreset(0),
            Some(DeviceState::default()),
            &gone,
        );
        assert_eq!(app.device_state, loaded);
        assert!(app.state_unread, "the reconnect reads it back");
        assert!(
            app.status_message.starts_with(app::PARTLY_LOADED),
            "{}",
            app.status_message
        );

        // A preset file failing to save touches no device state.
        let mut app = App::default();
        let disk = anyhow::anyhow!("disk full");
        recover_from_failure(&mut app, &None, &DeviceAction::SavePreset(0), None, &disk);
        assert!(!app.state_unread);
    }

    /// Findings of the f3281ae review: Gen 1 band switches went to models
    /// without them, and a preset without a Playback Level wrote the shown one.
    #[test]
    fn a_preset_load_writes_nothing_the_model_lacks_or_the_preset_left_out() {
        // A Gen 1 preset holds band switches; the MV6 Gen 2 has no address for them.
        let gen1 =
            PresetSlot::from_device_state("Gen 1", &DeviceState::default(), DeviceModel::Mvx2u);
        assert!(
            gen1.eq_bands
                .is_some_and(|bands| bands[0].enabled.is_some())
        );
        let mv6_gen2 = FakeDevice::with_state(
            DeviceModel::Mv6Gen2,
            DeviceState {
                playback_mix: 70,
                ..FakeDevice::seed_state(DeviceModel::Mv6Gen2)
            },
        );
        // The shown Playback Level is stale; the preset (from a Gen 1) has none.
        let shown = DeviceState {
            playback_mix: 20,
            ..DeviceState::default()
        };
        let after = load_on_fake(&mv6_gen2, &gen1, shown);
        assert_eq!(after.playback_mix, 70);
        let unknown: Vec<String> = mv6_gen2
            .log_since(0)
            .into_iter()
            .filter_map(|packet| match packet.kind {
                fake_hid::PacketKind::Set { feature, .. }
                    if feature.starts_with("unrecognised") =>
                {
                    Some(feature)
                }
                _ => None,
            })
            .collect();
        assert!(
            unknown.is_empty(),
            "SETs to addresses the MV6 Gen 2 lacks: {unknown:?}"
        );
    }

    #[test]
    fn a_re_read_that_finds_the_device_gone_says_so() {
        let fake = FakeDevice::new(DeviceModel::Mv6Gen2);
        let device = Some(fake.open());
        let mut app = App {
            device_model: DeviceModel::Mv6Gen2,
            ..App::default()
        };
        fake.faults_mut(|faults| faults.fail_io = true);
        let timeout = anyhow::anyhow!("No reply");
        recover_from_failure(
            &mut app,
            &device,
            &DeviceAction::SetMute(true),
            None,
            &timeout,
        );
        assert!(!app.device_connected);
        assert!(app.state_unread);
        // Not "when plugged back in": it may still be (`LOST_HINT`).
        assert!(
            app.status_message.contains(LOST_HINT),
            "{}",
            app.status_message
        );
    }

    /// A write that finds the device gone may follow a replug nothing saw,
    /// which can unmute the mic: the Muted its snapshot holds isn't put back.
    #[test]
    fn a_write_that_finds_the_device_gone_shows_mute_off() {
        let before = DeviceState {
            muted: true,
            gain_tenths: 240,
            ..DeviceState::default()
        };
        let mut app = App {
            device_model: DeviceModel::Mvx2uGen2,
            device_state: before.clone(),
            ..App::default()
        };
        app.device_state.gain_tenths = 255;
        let gone = anyhow::Error::new(device::Disconnected("gone".into()));
        recover_from_failure(
            &mut app,
            &None,
            &DeviceAction::SetGain(255),
            Some(before),
            &gone,
        );
        assert_eq!(app.device_state.gain_tenths, 240, "the step is undone");
        assert!(!app.device_state.muted && app.mute_unconfirmed.is_some());
        // The rest was read before the loss: still saved by `s`, and a
        // write fails as disconnected rather than asking for `r`.
        assert!(!app.state_unread);
        assert!(!app.device_connected);
    }

    /// The live poll only announces a change it can tell is one: while the
    /// settings are unread it reads mute alone, since the screen holds
    /// defaults, and in Auto Level the device moves its own gain (kept, not
    /// announced).
    #[test]
    fn the_live_poll_keeps_quiet_where_a_change_isnt_one() {
        let poll_after = |app_state: DeviceState, unread: bool| {
            let fake = FakeDevice::new(DeviceModel::Mv6Gen2);
            let device = Some(fake.open());
            let mut app = App {
                device_model: DeviceModel::Mv6Gen2,
                device_state: app_state,
                state_unread: unread,
                ..App::default()
            };
            app.set_ok("before");
            poll_live(&mut app, &device);
            app
        };
        let seeded = fake_hid::FakeDevice::seed_state(DeviceModel::Mv6Gen2);

        // Unread: only mute is read, so the default 36 dB on screen isn't
        // announced as a change on the device.
        let app = poll_after(DeviceState::default(), true);
        assert_eq!(app.device_state.gain_tenths, 360);
        assert!(
            !app.status_message.contains("Gain"),
            "{}",
            app.status_message
        );

        // Auto Level: a gain moving is the device's own.
        let auto = DeviceState {
            mode: InputMode::Auto,
            gain_tenths: 100,
            ..seeded.clone()
        };
        let fake = FakeDevice::with_state(DeviceModel::Mv6Gen2, auto.clone());
        let mut app = App {
            device_model: DeviceModel::Mv6Gen2,
            device_state: DeviceState {
                gain_tenths: 300,
                ..auto
            },
            ..App::default()
        };
        app.set_ok("before");
        poll_live(&mut app, &Some(fake.open()));
        assert_eq!(app.device_state.gain_tenths, 100);
        assert_eq!(app.status_message, "before");

        // Read and in Manual, it is announced.
        let app = poll_after(
            DeviceState {
                gain_tenths: 300,
                ..seeded
            },
            false,
        );
        assert!(
            app.status_message.starts_with("Gain → 24"),
            "{}",
            app.status_message
        );
    }

    /// On the MV7 a Tone changed in MOTIV while in Auto Level shows, so the
    /// next Mic Position key writes it, not the old Tone, back with the position.
    #[test]
    fn an_mv7_auto_level_change_made_elsewhere_shows() {
        let auto = DeviceState {
            mode: InputMode::Auto,
            ..fake_hid::FakeDevice::seed_state(DeviceModel::Mv7)
        };
        let fake = FakeDevice::with_state(DeviceModel::Mv7, auto.clone());
        let mut app = App {
            device_model: DeviceModel::Mv7,
            device_state: auto.clone(),
            ..App::default()
        };
        let bright = DeviceState {
            auto_tone: protocol::AutoTone::Bright,
            ..auto
        };
        fake.set_on_device(fake_hid::LiveField::Mode, &bright);
        poll_live(&mut app, &Some(fake.open()));
        assert_eq!(app.device_state.auto_tone, protocol::AutoTone::Bright);
        assert_eq!(app.device_state.auto_position, bright.auto_position);
        assert_eq!(app.status_message, "Tone → Bright (changed on the device)");
    }

    /// A first readback that fails leaves only defaults, which were never
    /// the mic's: until a readback works, only Mute shows and takes focus,
    /// and the other tabs are locked. `r` that reads the device brings back
    /// the rest. On every model.
    #[test]
    fn settings_never_read_show_only_mute_until_r_reads_them() {
        for model in MODELS {
            let fake = FakeDevice::new(model);
            let mut device = Some(fake.open());
            let mut app = App {
                device_model: model,
                ..App::default()
            };
            let feature = match model {
                DeviceModel::Mv7 => {
                    fake.faults_mut(|faults| faults.unanswered_line = Some("inputGain".into()));
                    None
                }
                DeviceModel::Mvx2u
                | DeviceModel::Mvx2uGen2
                | DeviceModel::Mv6
                | DeviceModel::Mv6Gen2
                | DeviceModel::Mv7Plus => Some("GAIN"),
            };
            fake.faults_mut(|faults| faults.refused_get = feature.map(Into::into));
            load_initial_state(&mut app, device.as_ref());
            assert!(app.settings_never_read && app.state_unread, "{model:?}");
            assert_eq!(app.focus, app::Focus::Mute, "{model:?}");
            app.focus_next();
            assert_eq!(app.focus, app::Focus::Mute, "{model:?}");
            app.focus_prev();
            assert_eq!(app.focus, app::Focus::Mute, "{model:?}");
            assert!(app.is_tab_locked(app::Tab::Eq) && app.is_tab_locked(app::Tab::Info));
            assert!(app.offers(&DeviceAction::SetMute(true)), "{model:?}");
            fake.faults_mut(|faults| {
                faults.refused_get = None;
                faults.unanswered_line = None;
            });
            apply_action(&mut app, &mut device, DeviceAction::Refresh, None);
            assert!(!app.settings_never_read && !app.state_unread, "{model:?}");
            assert!(!app.is_tab_locked(app::Tab::Info), "{model:?}");
            app.focus_next();
            assert_ne!(app.focus, app::Focus::Mute, "{model:?}: focus moves again");
        }
    }

    /// A first readback that found another shurectl holding the device shows
    /// no control: Enter and arrows send nothing. Once the device is free the
    /// live poll reads everything, and so does `r` (which tries for a second,
    /// not 5); the fake isn't held here, so both read at once. Unplugged, the
    /// screen no longer blames another shurectl.
    #[test]
    fn waiting_for_the_device_reads_it_once_free_and_offers_nothing_before() {
        let waiting = |model| App {
            device_model: model,
            settings_never_read: true,
            waiting_for_device: true,
            state_unread: true,
            focus: app::Focus::Mute,
            device_connected: true,
            ..App::default()
        };
        for model in MODELS {
            let fake = FakeDevice::new(model);
            let mut device = Some(fake.open());
            let mut app = waiting(model);
            assert!(app.toggle_focused().is_none(), "{model:?}");
            assert!(app.adjust_focused(1).is_none(), "{model:?}");
            poll_live(&mut app, &device);
            assert!(
                !app.waiting_for_device && !app.settings_never_read && !app.state_unread,
                "{model:?}: {}",
                app.status_message
            );
            assert!(!app.is_tab_locked(app::Tab::Info), "{model:?}");
            let mut app = waiting(model);
            apply_action(&mut app, &mut device, DeviceAction::Refresh, None);
            assert!(
                !app.waiting_for_device && !app.settings_never_read,
                "{model:?}: r: {}",
                app.status_message
            );
            // Unplugged, nothing can be sent either: still no Mute
            // (maintainer decision 2026-11-29).
            let mut app = waiting(model);
            app.device_connected = false;
            assert!(!app.is_waiting_for_device(), "{model:?}");
            assert!(app.shows_no_controls(), "{model:?}");
            assert!(
                app.toggle_focused().is_none(),
                "{model:?}: no Mute while unplugged"
            );
        }
    }

    /// `r` or a reconnect that finds the device busy before its settings
    /// were ever read waits as the startup readback does; once they were
    /// read, Busy goes on to `recover_from_failure()`. `r` on a waiting
    /// device that has since been unplugged doesn't say it is waiting.
    #[test]
    fn a_busy_read_before_any_read_waits_for_the_device() {
        let mut app = App {
            settings_never_read: true,
            device_connected: true,
            ..App::default()
        };
        let busy = || anyhow::Error::new(device::Busy);
        wait_if_never_read(&mut app, busy()).expect("waits");
        assert!(app.waiting_for_device && !app.status_is_error);
        assert_eq!(app.status_message, WAITING_FOR_DEVICE);
        let mut read = App::default();
        let err = wait_if_never_read(&mut read, busy()).expect_err("passed on");
        assert!(is_busy(&err) && !read.waiting_for_device);
        assert!(read.state_unread && read.mute_unconfirmed.is_some());
        app.device_connected = false;
        app.set_err("gone");
        apply_action(&mut app, &mut None, DeviceAction::Refresh, None);
        assert_ne!(app.status_message, WAITING_FOR_DEVICE);
    }

    /// A mode switch whose re-read fails says the switch landed, so a
    /// script or user doesn't switch again: the MV7 re-reads everything after
    /// one, and here its first line goes unanswered.
    #[test]
    fn a_mode_switch_whose_re_read_fails_says_it_switched() {
        let fake = FakeDevice::new(DeviceModel::Mv7);
        let mut device = Some(fake.open());
        let mut app = App {
            device_model: DeviceModel::Mv7,
            ..App::default()
        };
        load_initial_state(&mut app, device.as_ref());
        let before = app.device_state.clone();
        fake.faults_mut(|faults| faults.unanswered_line = Some("micMute".into()));
        apply_action(
            &mut app,
            &mut device,
            DeviceAction::SetMode(InputMode::Auto),
            Some(before),
        );
        assert!(app.status_is_error);
        assert!(
            app.status_message
                == "Mode → Auto Level, but the read after it failed — press r to retry. \
                    Couldn't read Mute: no reply from the MV7 to \"micMute\".",
            "{}",
            app.status_message
        );
    }

    /// A mode changed elsewhere whose re-read fails says so once, with only
    /// the mode: the other values were read before the failed readback.
    #[test]
    fn a_failed_reread_after_a_mode_change_announces_only_the_mode() {
        let seeded = fake_hid::FakeDevice::seed_state(DeviceModel::Mv6Gen2);
        let fake = FakeDevice::with_state(
            DeviceModel::Mv6Gen2,
            DeviceState {
                mode: InputMode::Auto,
                gain_tenths: 300,
                ..seeded.clone()
            },
        );
        fake.faults_mut(|faults| faults.refused_get = Some("HPF".into()));
        let mut app = App {
            device_model: DeviceModel::Mv6Gen2,
            device_state: seeded,
            ..App::default()
        };
        poll_live(&mut app, &Some(fake.open()));
        assert!(app.state_unread);
        assert!(app.status_is_error);
        let status = &app.status_message;
        assert!(
            status.starts_with(&format!("{STATE_UNREAD_HINT} HPF: ")),
            "{status}"
        );
        assert!(
            status.ends_with(". Mode → Auto Level (changed on the device)."),
            "{status}"
        );
        assert!(!status.contains("Gain →"), "{status}");
        assert_eq!(status.matches(STATE_UNREAD_HINT).count(), 1, "{status}");
    }

    /// A successful `r` asks for the meter again when its stream has ended,
    /// as after an audio server restart, though it was on the device's input;
    /// not while it still reads.
    #[test]
    fn r_restarts_a_meter_that_went_silent() {
        let mut device = Some(FakeDevice::new(DeviceModel::Mvx2uGen2).open());
        let now = Instant::now();
        let mut app = App {
            device_model: DeviceModel::Mvx2uGen2,
            meter_input: Some(meter::MeterInput::Device("Shure MVX2U".into())),
            meter_clock: Some(now),
            ..App::default()
        };
        app.peak_window.lock().expect("window").push(now, -600);
        refresh(&mut app, &mut device).expect("refresh");
        assert!(!app.meter_restart_pending, "silence is still a reading");

        app.meter_clock = Some(now + Duration::from_secs(4));
        refresh(&mut app, &mut device).expect("refresh");
        assert!(app.meter_restart_pending);
    }

    /// A gain check doesn't go on listening to a meter that couldn't start, and
    /// the error goes once a late start succeeds, but not another error.
    #[test]
    fn a_meter_that_cannot_start_stops_the_gain_check() {
        for news in [MeterNews::Stalled, MeterNews::Failed("busy".to_string())] {
            let mut app = App {
                gain_check: Some(gain_check::GainCheck::Listening(
                    gain_check::Listening::new(240, true),
                )),
                ..App::default()
            };
            show_meter_news(&mut app, news);
            assert!(app.gain_check.is_none() && app.meter_unavailable);
            assert!(app.status_is_error);
            assert!(app.status_message.starts_with("Gain check stopped. Meter"));
            assert!(
                app.status_message.len() <= STATUS_FIT,
                "{}",
                app.status_message
            );
        }

        let started = || MeterNews::Started(MeterInput::Default);
        let mut app = App::default();
        show_meter_news(&mut app, MeterNews::Stalled);
        show_meter_news(&mut app, started());
        assert!(!app.meter_unavailable && !app.status_is_error);

        // Another error stays, also one the stall was added to.
        app.set_err("Device error: x.");
        show_meter_news(&mut app, started());
        assert_eq!(app.status_message, "Device error: x.");
        show_meter_news(&mut app, MeterNews::Stalled);
        assert!(app.status_message.ends_with(METER_STALLED));
        show_meter_news(&mut app, started());
        assert_eq!(app.status_message, "Device error: x.");
        assert!(app.status_is_error);
    }

    /// With two of a model connected, the product name could match the other
    /// one's input, so the meter gets only the serial to look for.
    #[test]
    fn a_product_name_shared_by_two_devices_is_not_used() {
        let found = |model| device::DeviceInfo {
            path: String::new(),
            serial: String::new(),
            model,
            not_genuine: false,
        };
        let product = || Some("Shure MV7+".to_string());
        let (plus, mv6) = (DeviceModel::Mv7Plus, DeviceModel::Mv6);
        let one = [found(plus), found(mv6)];
        assert_eq!(distinct_product(&one, plus, product()), product());
        let two = [found(plus), found(mv6), found(plus)];
        assert_eq!(distinct_product(&two, plus, product()), None);
    }

    /// Losing the device inside `step()` clears `meter_input` and `peak_window`
    /// straight away (for `--qa` as well as the real event loop), whether the
    /// loss is found by a write, a poll, or an `r` whose reopen then fails.
    #[test]
    fn disconnecting_in_step_clears_meter_readings_and_input() {
        for case in ["write", "poll", "refresh_unopenable"] {
            let fake = FakeDevice::new(DeviceModel::Mvx2u);
            let mut device = Some(fake.open());
            let mut app = App {
                device_model: DeviceModel::Mvx2u,
                focus: app::Focus::Gain,
                meter_input: Some(meter::MeterInput::Device("Shure MVX2U".into())),
                ..App::default()
            };
            load_initial_state(&mut app, device.as_ref());
            let now = Instant::now();
            app.peak_window.lock().expect("lock").push(now, -80);
            let hits = mouse::HitMap::default();
            let mut loop_state = LoopState::new(now);

            let (event, at) = match case {
                "write" => {
                    fake.unplug();
                    (
                        Some(Event::Key(crossterm::event::KeyEvent::new(
                            KeyCode::Right,
                            KeyModifiers::NONE,
                        ))),
                        Duration::ZERO,
                    )
                }
                "poll" => {
                    fake.unplug();
                    (None, LIVE_POLL_INTERVAL)
                }
                _ => {
                    // Dead handle whose reopen fails with a non-disconnect
                    // error takes `reconnect()`'s `mark_never_read()` branch
                    // instead of `forget_on_loss()`.
                    fake.unplug();
                    fake.replug();
                    fake.faults_mut(|faults| faults.fail_open = true);
                    (
                        Some(Event::Key(crossterm::event::KeyEvent::new(
                            KeyCode::Char('r'),
                            KeyModifiers::NONE,
                        ))),
                        Duration::ZERO,
                    )
                }
            };
            step(
                &mut app,
                &mut device,
                &hits,
                true,
                event,
                now + at,
                &mut loop_state,
            );

            assert!(!app.device_connected, "{case}");
            assert!(app.meter_input.is_none(), "{case}");
            let pw = app.peak_window.lock().expect("lock");
            assert!(pw.short.max(now + at).is_none(), "{case}: short");
            assert!(pw.long.max(now + at).is_none(), "{case}: long");
        }
    }

    /// A write pushes the next live poll a second past when it ended, so a
    /// slow one, such as a preset load, doesn't leave the poll due at once.
    #[test]
    fn a_write_pushes_the_next_live_poll_back() {
        let fake = FakeDevice::new(DeviceModel::Mv6Gen2);
        let mut device = Some(fake.open());
        let mut app = App {
            device_model: DeviceModel::Mv6Gen2,
            ..App::default()
        };
        load_initial_state(&mut app, device.as_ref());
        let hits = mouse::HitMap::default();
        let now = Instant::now();
        let mut loop_state = LoopState::new(now);
        let mut run = |event: Option<KeyCode>, at: Duration| {
            let event = event
                .map(|code| Event::Key(crossterm::event::KeyEvent::new(code, KeyModifiers::NONE)));
            let start = fake.log_len();
            step(
                &mut app,
                &mut device,
                &hits,
                true,
                event,
                now + at,
                &mut loop_state,
            );
            fake.log_since(start)
        };
        let mute_gets = |packets: &[fake_hid::Packet]| {
            packets
                .iter()
                .filter(|p| matches!(&p.kind, fake_hid::PacketKind::Get { feature } if feature == "MUTE"))
                .count()
        };
        run(Some(KeyCode::Down), Duration::ZERO);
        // Enter on Mute when a poll is due: the SET goes out, the poll waits.
        let packets = run(Some(KeyCode::Enter), Duration::from_secs(1));
        assert!(packets.iter().any(
            |p| matches!(&p.kind, fake_hid::PacketKind::Set { feature, .. } if feature == "MUTE")
        ));
        assert_eq!(mute_gets(&packets), 0);
        assert_eq!(mute_gets(&run(None, Duration::from_millis(1900))), 0);
        assert_eq!(mute_gets(&run(None, Duration::from_secs(2))), 1);
        // A write that takes 120 ms (two writes of 60 ms) pushes it that much further.
        fake.faults_mut(|faults| faults.slow_writes = Some(Duration::from_millis(60)));
        run(Some(KeyCode::Enter), Duration::from_secs(3));
        fake.faults_mut(|faults| faults.slow_writes = None);
        assert_eq!(mute_gets(&run(None, Duration::from_millis(4100))), 0);
        assert_eq!(mute_gets(&run(None, Duration::from_millis(4300))), 1);
    }

    /// Finding of the 09e9569 review: a wheel adjustment still pending when the
    /// next key changed the screen took that key's change in with it.
    #[test]
    fn a_pending_wheel_adjustment_goes_out_before_the_next_key() {
        let fake = FakeDevice::new(DeviceModel::Mv7);
        let mut device = Some(fake.open());
        let mut app = App {
            device_model: DeviceModel::Mv7,
            ..App::default()
        };
        load_initial_state(&mut app, device.as_ref());
        let mut hits = mouse::HitMap::default();
        hits.control(ratatui::layout::Rect::new(1, 5, 70, 3), app::Focus::Gain);
        let now = Instant::now();
        let mut loop_state = LoopState::new(now);
        let key = |code| {
            Some(Event::Key(crossterm::event::KeyEvent::new(
                code,
                KeyModifiers::NONE,
            )))
        };
        let wheel = Some(Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 30,
            row: 6,
            modifiers: KeyModifiers::NONE,
        }));

        step(
            &mut app,
            &mut device,
            &hits,
            true,
            wheel,
            now,
            &mut loop_state,
        );
        assert!(loop_state.pending_scroll.is_some());
        // ↑ to Mute writes the pending gain first.
        step(
            &mut app,
            &mut device,
            &hits,
            true,
            key(KeyCode::Up),
            now,
            &mut loop_state,
        );
        assert!(loop_state.pending_scroll.is_none());
        assert_eq!(app.focus, app::Focus::Mute);
        // The mic rejects the mute: only the mute is undone, the gain stands.
        fake.faults_mut(|faults| faults.refuse = 1);
        step(
            &mut app,
            &mut device,
            &hits,
            true,
            key(KeyCode::Enter),
            now,
            &mut loop_state,
        );
        assert!(!app.device_state.muted);
        assert_eq!(app.device_state.gain_tenths, 255);
        let mic = device
            .as_ref()
            .expect("device")
            .get_state()
            .expect("readback")
            .state;
        assert!(!mic.muted);
        assert_eq!(mic.gain_tenths, 255);
    }

    /// A held Enter's repeats arrive as presses, the first after a longer
    /// pause: it opens a prompt but never confirms it, nor do two presses in a
    /// row. One that stands alone does, and another key right after cancels it.
    #[test]
    fn only_an_enter_that_stands_alone_confirms_a_prompt() {
        let model = DeviceModel::Mvx2uGen2;
        // When Enter is pressed, in ms from the first, which opens the prompt.
        let run = |presses: &[u64], then: Option<KeyCode>| {
            let fake = FakeDevice::new(model);
            let mut device = Some(fake.open());
            let mut app = App {
                device_model: model,
                ..App::default()
            };
            load_initial_state(&mut app, device.as_ref());
            app.active_tab = app::Tab::Info;
            app.focus = app::Focus::FactoryReset;
            let start = Instant::now();
            let mut loop_state = LoopState::new(start);
            let hits = mouse::HitMap::default();
            let mut pass = |app: &mut App, key: Option<KeyCode>, ms: u64| {
                let event = key.map(|code| Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
                let now = start + Duration::from_millis(ms);
                step(app, &mut device, &hits, true, event, now, &mut loop_state);
            };
            for ms in presses {
                pass(&mut app, Some(KeyCode::Enter), *ms);
            }
            let last = presses.last().expect("a press");
            if then.is_some() {
                pass(&mut app, then, last + 20);
            }
            for idle in 1..8 {
                pass(&mut app, None, last + 50 * idle);
            }
            let reset = fake.log_since(0).iter().any(|packet| {
                matches!(&packet.kind, fake_hid::PacketKind::Set { feature, .. }
                    if feature == "FACTORY_RESET")
            });
            (reset, app.confirming_factory_reset)
        };
        let held = [0, 500, 533, 566, 600];
        assert_eq!(run(&held, None), (false, true), "held");
        assert_eq!(run(&[0, 120], None), (false, true), "twice in a row");
        assert_eq!(run(&[0, 500], None), (true, false), "a press of its own");
        assert_eq!(run(&[0, 500, 533, 1200], None), (true, false), "let go");
        assert_eq!(run(&[0, 500], Some(KeyCode::Esc)), (false, false), "Esc");
    }

    /// What can come between the confirming Enter and its confirmation: a
    /// wheel tick or click the prompt ignores doesn't drop it, `q` cancels it
    /// and says so before a second one quits, and it confirms nothing while the
    /// size notice hides the prompt or once another Enter follows.
    #[test]
    fn a_confirming_enter_is_never_dropped_without_a_word() {
        let model = DeviceModel::Mvx2uGen2;
        let press = |code| Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
        let mouse = |kind| {
            Event::Mouse(MouseEvent {
                kind,
                column: 0,
                row: 0,
                modifiers: KeyModifiers::NONE,
            })
        };
        // `events` in ms after the confirming Enter, and whether the screen
        // fits from then on.
        let run_then = |events: Vec<(u64, Event)>, fits: bool, reopen: bool| {
            let fake = FakeDevice::new(model);
            let mut device = Some(fake.open());
            let mut app = App {
                device_model: model,
                ..App::default()
            };
            load_initial_state(&mut app, device.as_ref());
            app.active_tab = app::Tab::Info;
            app.focus = app::Focus::FactoryReset;
            let start = Instant::now();
            let mut loop_state = LoopState::new(start);
            let hits = mouse::HitMap::default();
            let mut pass = |app: &mut App, event, fits, ms| {
                let now = start + Duration::from_millis(ms);
                step(app, &mut device, &hits, fits, event, now, &mut loop_state);
            };
            pass(&mut app, Some(press(KeyCode::Enter)), true, 0);
            pass(&mut app, Some(press(KeyCode::Enter)), true, 500);
            for (ms, event) in events {
                pass(&mut app, Some(event), fits, 500 + ms);
            }
            app.confirming_factory_reset |= reopen;
            for idle in 1..6 {
                pass(&mut app, None, fits, 700 + 50 * idle);
            }
            let reset = fake.log_since(0).iter().any(|packet| {
                matches!(&packet.kind, fake_hid::PacketKind::Set { feature, .. }
                    if feature == "FACTORY_RESET")
            });
            (reset, app.should_quit, app.status_message)
        };
        let run = |events, fits| run_then(events, fits, false);
        for kind in [
            MouseEventKind::ScrollDown,
            MouseEventKind::Down(MouseButton::Right),
            MouseEventKind::Moved,
        ] {
            let (reset, quit, _) = run(vec![(50, mouse(kind))], true);
            assert!(reset && !quit, "{kind:?}");
        }
        let click = mouse(MouseEventKind::Down(MouseButton::Left));
        let (reset, _, status) = run(vec![(50, click.clone())], true);
        assert!(!reset);
        assert_eq!(status, "Factory reset cancelled.");
        let (reset, ..) = run_then(vec![(50, click)], true, true);
        assert!(!reset, "confirmed the prompt opened after it");

        let (reset, quit, status) = run(vec![(50, press(KeyCode::Char('q')))], true);
        assert!(!reset && !quit);
        assert_eq!(status, "Factory reset cancelled. Press q again to quit.");
        let twice = vec![
            (50, press(KeyCode::Char('q'))),
            (90, press(KeyCode::Char('q'))),
        ];
        let (reset, quit, _) = run(twice, true);
        assert!(!reset && quit);

        let (reset, ..) = run(vec![(50, Event::Resize(60, 20))], false);
        assert!(!reset, "hidden by the size notice");
        // Behind a slow poll: the repeat after the resize is still to come.
        let late = vec![(200, Event::Resize(90, 30)), (201, press(KeyCode::Enter))];
        let (reset, ..) = run(late, true);
        assert!(!reset, "a repeat was waiting");
    }

    /// A key held since it opened a device in the picker acts on nothing in the
    /// main screen; let go and pressed again, or another key, it does.
    #[test]
    fn a_key_held_from_the_picker_does_nothing() {
        for model in MODELS {
            // When `code` is pressed, in ms after it opened the device.
            let run = |code, presses: &[u64]| {
                let fake = FakeDevice::new(model);
                let mut device = Some(fake.open());
                let mut app = App {
                    device_model: model,
                    ..App::default()
                };
                load_initial_state(&mut app, device.as_ref());
                let start = Instant::now();
                let mut loop_state = LoopState::new(start);
                loop_state.picker_key = Some(HeldKey {
                    code: KeyCode::Enter,
                    until: start + FIRST_REPEAT_MAX,
                });
                let hits = mouse::HitMap::default();
                for ms in presses {
                    let event = Some(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
                    let now = start + Duration::from_millis(*ms);
                    step(
                        &mut app,
                        &mut device,
                        &hits,
                        true,
                        event,
                        now,
                        &mut loop_state,
                    );
                }
                app.device_state.mode
            };
            let held = [500, 533, 566, 600, 633, 666, 900, 1190];
            assert_eq!(run(KeyCode::Enter, &held), InputMode::Manual, "{model:?}");
            assert_eq!(run(KeyCode::Enter, &[1100]), InputMode::Auto, "{model:?}");
            assert_eq!(
                run(KeyCode::Enter, &[500, 533, 900]),
                InputMode::Auto,
                "{model:?}"
            );
            assert_eq!(run(KeyCode::Char(' '), &[500]), InputMode::Auto);
        }
    }

    /// Repeats that queued up behind a slow read or write are still repeats, of
    /// a key held since the picker and of an Enter on a prompt, however long it
    /// took. Once nothing waited for a while, the next press is a new one.
    #[test]
    fn a_held_key_is_still_held_behind_a_slow_device() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let enter = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let mut loop_state = LoopState::new(start);
        loop_state.picker_key = Some(HeldKey {
            code: KeyCode::Enter,
            until: at(300),
        });
        assert!(loop_state.held_from_picker(&enter, at(100)));
        loop_state.input_waited(Duration::from_millis(700));
        assert!(loop_state.held_from_picker(&enter, at(800)));
        assert!(!loop_state.held_from_picker(&enter, at(1200)));

        loop_state.last_enter = Some(at(2000));
        loop_state.input_waited(Duration::from_millis(700));
        loop_state.enter_on_prompt(at(2700));
        assert!(loop_state.confirm_due.is_none(), "a repeat");
        loop_state.enter_on_prompt(at(3100));
        assert!(loop_state.confirm_due.is_some(), "a press of its own");
    }

    /// The whole load is one turn at the device, so another shurectl can't come
    /// between the Gain Lock unlock and re-lock.
    #[test]
    fn a_preset_load_takes_one_turn_at_the_device() {
        for model in MODELS {
            let state = FakeDevice::seed_state(model);
            // Other values than the device's, or the MV7 has nothing to write.
            let saved = protocol::DeviceState {
                gain_tenths: 120,
                monitor_mix: 10,
                ..state.clone()
            };
            let slot = PresetSlot::from_device_state("", &saved, model);
            let dev = FakeDevice::new(model).open();
            let turns = dev.turns();
            apply_preset_to_device(&Some(dev), &slot, &state, model, true).expect("loaded");
            assert_eq!(turns(), 1, "{model:?}");
        }
    }

    /// A held arrow key's repeats that wait behind a slow write go out as one,
    /// so the gain stops when the key is let go; one press alone goes out at
    /// once, and another key writes what is pending first.
    #[test]
    fn a_held_arrows_waiting_repeats_are_written_as_one() {
        for model in MODELS {
            let fake = FakeDevice::new(model);
            let mut device = Some(fake.open());
            let mut app = App {
                device_model: model,
                ..App::default()
            };
            load_initial_state(&mut app, device.as_ref());
            app.focus = app::Focus::Gain;
            let now = Instant::now();
            let mut loop_state = LoopState::new(now);
            let hits = mouse::HitMap::default();
            let gains = |from: usize| {
                let packets = fake.log_since(from);
                let gain_set = |packet: &&fake_hid::Packet| match &packet.kind {
                    fake_hid::PacketKind::Set { feature, .. } => feature == "GAIN",
                    fake_hid::PacketKind::Text { line, .. } => line.starts_with("inputGain "),
                    fake_hid::PacketKind::Get { .. }
                    | fake_hid::PacketKind::Confirm
                    | fake_hid::PacketKind::Refused { .. } => false,
                };
                packets.iter().filter(gain_set).count()
            };
            let mut pass = |app: &mut App, key: Option<KeyCode>, more_queued| {
                loop_state.more_queued = more_queued;
                let event = key.map(|code| Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
                step(app, &mut device, &hits, true, event, now, &mut loop_state);
            };
            let start = fake.log_len();
            let before = app.device_state.gain_tenths;
            pass(&mut app, Some(KeyCode::Left), false);
            let step_tenths = before - app.device_state.gain_tenths;
            assert_eq!(gains(start), 1, "{model:?}: one press");

            let start = fake.log_len();
            for more_queued in [true, true, true, false] {
                pass(&mut app, Some(KeyCode::Left), more_queued);
            }
            assert_eq!(gains(start), 0, "{model:?}: still waiting");
            pass(&mut app, None, false);
            assert_eq!(gains(start), 1, "{model:?}: four repeats");
            let now_shown = app.device_state.gain_tenths;
            assert_eq!(now_shown, before - 5 * step_tenths, "{model:?}");

            let start = fake.log_len();
            pass(&mut app, Some(KeyCode::Left), true);
            pass(&mut app, Some(KeyCode::Down), false);
            assert_eq!(gains(start), 1, "{model:?}: before the next key");
            assert_ne!(app.focus, app::Focus::Gain, "{model:?}");
            let held = fake.open().get_state().expect("readback").state;
            assert_eq!(held.gain_tenths, now_shown - step_tenths, "{model:?}");
        }
    }

    /// A rescan says what it is doing before it blocks the picker, also where
    /// the selected device shows why it couldn't be read.
    #[test]
    fn a_rescan_says_so_over_a_rows_reason() {
        let mut picker = picker::Picker::new(vec![picker::PickerRow {
            busy: true,
            serial: None,
            name: None,
            problem: None,
            not_genuine: false,
            path: "fake".into(),
            model: DeviceModel::Mv7Plus,
        }]);
        let (width, height) = ui::MIN_SIZE;
        let mut terminal =
            Terminal::new(ratatui::backend::TestBackend::new(width, height)).expect("terminal");
        scan_into(&mut terminal, &mut picker, Vec::new()).expect("draw");
        let drawn = terminal.backend().to_string();
        assert!(drawn.contains("Looking for Shure devices…"), "{drawn}");
        assert!(picker.rows.is_empty());
    }

    /// Wheel ticks against a clamped bound send no traffic, a burst that hits
    /// the ceiling and keeps scrolling still writes the ceiling once, and a
    /// burst that scrolls away and back to its starting value sends nothing.
    #[test]
    fn clamped_and_roundtrip_wheel_bursts_send_no_redundant_traffic() {
        let model = DeviceModel::Mv6;
        let fake = FakeDevice::new(model);
        let mut device = Some(fake.open());
        let mut app = App {
            device_model: model,
            ..App::default()
        };
        load_initial_state(&mut app, device.as_ref());
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40)).expect("terminal");
        let mut hits = mouse::HitMap::default();
        terminal
            .draw(|frame| hits = ui::draw(frame, &app))
            .expect("draw");
        let (area, _) = hits
            .regions()
            .iter()
            .find(|(_, target)| *target == mouse::Target::Control(app::Focus::Gain))
            .expect("Gain drawn");
        let wheel = |kind| {
            Some(Event::Mouse(MouseEvent {
                kind,
                column: area.x,
                row: area.y,
                modifiers: KeyModifiers::NONE,
            }))
        };
        let now = Instant::now();
        let mut loop_state = LoopState::new(now);

        // Burst from 24 dB past the 36 dB ceiling: the extra clamped ticks
        // keep the pending 36 dB write, which flushes once on an idle pass.
        for _ in 0..15 {
            step(
                &mut app,
                &mut device,
                &hits,
                true,
                wheel(MouseEventKind::ScrollUp),
                now,
                &mut loop_state,
            );
        }
        assert_eq!(app.device_state.gain_tenths, 360);
        assert!(loop_state.pending_scroll.is_some());
        step(
            &mut app,
            &mut device,
            &hits,
            true,
            None,
            now,
            &mut loop_state,
        );
        assert!(loop_state.pending_scroll.is_none());
        let mic = device
            .as_ref()
            .expect("device")
            .get_state()
            .expect("readback")
            .state;
        assert_eq!(mic.gain_tenths, 360);

        // Further wheel ticks at the ceiling send zero packets (no poll, no SET).
        let before = fake.log_len();
        step(
            &mut app,
            &mut device,
            &hits,
            true,
            wheel(MouseEventKind::ScrollUp),
            now,
            &mut loop_state,
        );
        step(
            &mut app,
            &mut device,
            &hits,
            true,
            None,
            now,
            &mut loop_state,
        );
        assert!(
            fake.log_since(before).is_empty(),
            "clamped wheel tick sent packets: {:?}",
            fake.log_since(before)
        );

        // Scrolling down and straight back up in one burst leaves net change 0
        // and sends nothing on flush.
        let before = fake.log_len();
        step(
            &mut app,
            &mut device,
            &hits,
            true,
            wheel(MouseEventKind::ScrollDown),
            now,
            &mut loop_state,
        );
        step(
            &mut app,
            &mut device,
            &hits,
            true,
            wheel(MouseEventKind::ScrollUp),
            now,
            &mut loop_state,
        );
        step(
            &mut app,
            &mut device,
            &hits,
            true,
            None,
            now,
            &mut loop_state,
        );
        assert_eq!(app.device_state.gain_tenths, 360);
        assert!(
            fake.log_since(before).is_empty(),
            "roundtrip wheel burst sent packets: {:?}",
            fake.log_since(before)
        );
    }

    /// An MV7 slower than the live poll's 200 ms a line still gets its step:
    /// before refusing one the poll couldn't check, the value is read again
    /// with a longer wait (`reread_stepped()`).
    #[test]
    fn an_mv7_step_the_poll_couldnt_check_reads_the_value_again() {
        let model = DeviceModel::Mv7;
        let fake = FakeDevice::new(model);
        let mut device = Some(fake.open());
        let mut app = App {
            device_model: model,
            ..App::default()
        };
        load_initial_state(&mut app, device.as_ref());
        let before = app.device_state.clone();
        // The poll's first line goes unanswered, so it reads nothing else.
        fake.faults_mut(|faults| faults.unanswered_line = Some("micMute".into()));
        let now = Instant::now();
        let mut loop_state = LoopState::new(now);
        let gain_tenths = before.gain_tenths + model.gain_step_tenths();
        app.device_state.gain_tenths = gain_tenths;
        send_from_tui(
            &mut app,
            &mut device,
            DeviceAction::SetGain(gain_tenths),
            Some(before),
            now,
            &mut loop_state,
        );
        assert!(!app.status_is_error, "{}", app.status_message);
        fake.faults_mut(|faults| faults.unanswered_line = None);
        let mic = device
            .as_ref()
            .expect("device")
            .get_state()
            .expect("readback")
            .state;
        assert_eq!(mic.gain_tenths, gain_tenths);
    }

    /// Scroll the MV7's gain, let `between` change the fake, then click the
    /// Auto Level pill: the pending wheel step is written first. Returns the
    /// app and what the mic has afterwards.
    fn wheel_then_click_auto_level(between: impl FnOnce(&FakeDevice, &App)) -> (App, DeviceState) {
        let model = DeviceModel::Mv7;
        let fake = FakeDevice::new(model);
        let mut device = Some(fake.open());
        let mut app = App {
            device_model: model,
            ..App::default()
        };
        load_initial_state(&mut app, device.as_ref());
        let draw = |app: &App| {
            let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40))
                .expect("terminal");
            let mut hits = mouse::HitMap::default();
            terminal
                .draw(|frame| hits = ui::draw(frame, app))
                .expect("draw");
            hits
        };
        let at = |hits: &mouse::HitMap, target| {
            let (area, _) = hits
                .regions()
                .iter()
                .find(|(_, found)| *found == target)
                .expect("target drawn");
            (area.x, area.y)
        };
        let mouse = |kind, (column, row)| {
            Some(Event::Mouse(MouseEvent {
                kind,
                column,
                row,
                modifiers: KeyModifiers::NONE,
            }))
        };
        let now = Instant::now();
        let mut loop_state = LoopState::new(now);
        let hits = draw(&app);
        let gain = at(&hits, mouse::Target::Control(app::Focus::Gain));
        step(
            &mut app,
            &mut device,
            &hits,
            true,
            mouse(MouseEventKind::ScrollUp, gain),
            now,
            &mut loop_state,
        );
        assert!(loop_state.pending_scroll.is_some());
        between(&fake, &app);
        let hits = draw(&app);
        let auto_level = at(&hits, mouse::Target::Pill(app::Focus::Mode, 1));
        step(
            &mut app,
            &mut device,
            &hits,
            true,
            mouse(MouseEventKind::Down(MouseButton::Left), auto_level),
            now,
            &mut loop_state,
        );
        let mic = device
            .as_ref()
            .expect("device")
            .get_state()
            .expect("readback")
            .state;
        (app, mic)
    }

    /// Writing a pending wheel adjustment can change what the frame showed
    /// before a click aimed at it is handled; here the read before the step
    /// (`read_before_step()`) finds the mic switched to Auto elsewhere, so
    /// the gain isn't written. The click is dropped: it was on Auto Level,
    /// counted as one step from the Manual shown, and the read moved focus to
    /// Mode, so it would have sent Manual to a mic just switched to Auto.
    #[test]
    fn a_click_after_a_failed_wheel_write_changed_the_screen_is_dropped() {
        let (app, mic) = wheel_then_click_auto_level(|fake, _| {
            let auto = DeviceState {
                mode: InputMode::Auto,
                ..DeviceState::default()
            };
            fake.set_on_device(fake_hid::LiveField::Mode, &auto);
        });
        // Without the read finding the change, this tests nothing.
        assert!(
            app.status_message.contains("(changed on the device)"),
            "the read before the gain step must find Auto: {}",
            app.status_message
        );
        // The status says why the click did nothing.
        assert!(
            app.status_message.contains(STALE_MOUSE_NOTE),
            "{}",
            app.status_message
        );
        assert_eq!(app.device_state.mode, InputMode::Auto);
        assert_eq!(app.focus, app::Focus::Mode);
        assert_eq!(mic.mode, InputMode::Auto);
    }

    /// The same with nothing changed elsewhere, but the pending gain write
    /// unanswered: it fails and is read back, which puts the old gain on
    /// screen, so the click aimed at the frame before is dropped too.
    #[test]
    fn a_click_after_a_failed_wheel_write_read_back_is_dropped() {
        let (app, mic) = wheel_then_click_auto_level(|fake, app| {
            // The line the pending write sends, whatever the gain step is.
            let pending_gain = protocol::mv7_text::set_gain(app.device_state.gain_tenths).line;
            fake.faults_mut(|faults| faults.unanswered_line = Some(pending_gain));
        });
        assert!(
            app.status_is_error && app.status_message.contains(READ_BACK_NOTE),
            "the gain write must fail and be read back: {}",
            app.status_message
        );
        assert!(
            app.status_message.contains(STALE_MOUSE_NOTE),
            "{}",
            app.status_message
        );
        assert_eq!(mic.mode, InputMode::Manual);
        assert_eq!(app.device_state.mode, InputMode::Manual);
    }

    /// A device lost during the read after a mode switch that landed keeps
    /// the new mode on screen, as the status says it switched, and marks the
    /// rest unread rather than putting back the old values.
    #[test]
    fn a_mode_switch_that_landed_is_kept_when_its_re_read_loses_the_device() {
        let mut app = App {
            device_model: DeviceModel::Mv7,
            device_connected: true,
            device_state: DeviceState {
                mode: InputMode::Auto,
                ..DeviceState::default()
            },
            ..App::default()
        };
        let before = DeviceState {
            mode: InputMode::Manual,
            ..DeviceState::default()
        };
        let lost = anyhow::Error::new(device::Disconnected("read failed".into()))
            .context(WriteLanded(mode_switched_note(InputMode::Auto)));
        recover_from_failure(
            &mut app,
            &None,
            &DeviceAction::SetMode(InputMode::Auto),
            Some(before.clone()),
            &lost,
        );
        assert_eq!(app.device_state.mode, InputMode::Auto);
        assert!(app.state_unread);
        assert!(!app.device_connected);
        assert!(
            app.status_message
                .starts_with("Device error: Mode → Auto Level, but the read after it failed"),
            "{}",
            app.status_message
        );

        // The same loss on a write that didn't land puts the old value back.
        let mut app = App {
            device_model: DeviceModel::Mv7,
            device_connected: true,
            device_state: DeviceState {
                mode: InputMode::Auto,
                ..DeviceState::default()
            },
            ..App::default()
        };
        let lost = anyhow::Error::new(device::Disconnected("write failed".into()));
        recover_from_failure(
            &mut app,
            &None,
            &DeviceAction::SetMode(InputMode::Auto),
            Some(before),
            &lost,
        );
        assert_eq!(app.device_state.mode, InputMode::Manual);
    }

    /// A write another shurectl kept off the device sent nothing: the old
    /// values come back and nothing is re-read (that would wait as long
    /// again). That holds for a preset load too, which holds one lock for all
    /// its writes. The other shurectl may have changed them meanwhile, so they
    /// count as unread, and a Muted put back shows OFF: the poll waited too.
    #[test]
    fn a_busy_write_puts_the_old_value_back_without_a_re_read() {
        let shown = DeviceState {
            gain_tenths: 300,
            muted: false,
            ..DeviceState::default()
        };
        for (action, before, after) in [
            (
                DeviceAction::SetGain(300),
                DeviceState {
                    gain_tenths: 240,
                    ..DeviceState::default()
                },
                None,
            ),
            (
                DeviceAction::SetGain(300),
                DeviceState {
                    gain_tenths: 240,
                    muted: true,
                    ..DeviceState::default()
                },
                Some(DeviceState {
                    gain_tenths: 240,
                    muted: false,
                    ..DeviceState::default()
                }),
            ),
            (
                DeviceAction::LoadPreset(0),
                DeviceState {
                    gain_tenths: 180,
                    ..DeviceState::default()
                },
                None,
            ),
            (
                DeviceAction::SetMute(true),
                DeviceState {
                    muted: false,
                    ..DeviceState::default()
                },
                None,
            ),
            (
                DeviceAction::SetMute(false),
                DeviceState {
                    muted: true,
                    ..DeviceState::default()
                },
                Some(DeviceState {
                    muted: false,
                    ..DeviceState::default()
                }),
            ),
        ] {
            let fake = FakeDevice::new(DeviceModel::Mvx2uGen2);
            let device = Some(fake.open());
            let mut app = App {
                device_model: DeviceModel::Mvx2uGen2,
                device_connected: true,
                device_state: shown.clone(),
                ..App::default()
            };
            let start = fake.log_len();
            let busy = anyhow::Error::new(device::Busy);
            recover_from_failure(&mut app, &device, &action, Some(before.clone()), &busy);
            let shows_off = after.is_some();
            assert_eq!(app.device_state, after.unwrap_or(before), "{action:?}");
            assert!(fake.log_since(start).is_empty(), "{action:?}: re-read");
            assert!(app.device_connected && app.state_unread, "{action:?}");
            let expected = if shows_off {
                "not sent, mute shown OFF"
            } else {
                "not sent"
            };
            assert_eq!(
                app.status_message,
                format!("{}: {expected}. Press r to retry.", device::Busy),
                "{action:?}"
            );
            // With the error's cross, it fits an 80-column status bar.
            assert!(app.status_message.chars().count() <= 78, "{action:?}");
            // Gain steps wait for `r`; mute still goes.
            assert!(!app.offers(&DeviceAction::SetGain(250)), "{action:?}");
            assert!(app.offers(&DeviceAction::SetMute(true)), "{action:?}");
        }
    }

    /// An `r` that kept the settings, Mute shown ON turned OFF
    /// (`keep_read_settings_unread()`), says so in both its statuses: when
    /// the reopened handle found the device busy, and when it didn't answer.
    /// Each fits an 80-column status bar with its hint.
    #[test]
    fn a_failed_refresh_that_kept_the_settings_names_mute_shown_off() {
        let before = DeviceState {
            muted: true,
            ..DeviceState::default()
        };
        let busy = anyhow::Error::new(device::Busy);
        let timeout = anyhow::anyhow!("timeout");
        for (e, expected) in [
            (
                &busy,
                format!("{}: mute shown OFF. Press r to retry.", device::Busy),
            ),
            (
                &timeout,
                format!("{STATE_UNREAD_HINT} Mute shown OFF. timeout."),
            ),
        ] {
            let mut app = App {
                device_model: DeviceModel::Mvx2uGen2,
                device_connected: true,
                device_state: before.clone(),
                ..App::default()
            };
            keep_read_settings_unread(&mut app);
            recover_from_failure(
                &mut app,
                &None,
                &DeviceAction::Refresh,
                Some(before.clone()),
                e,
            );
            assert_eq!(app.status_message, expected);
            assert!(!app.device_state.muted && app.state_unread && app.device_connected);
            // The busy hint comes last, the unread one before the cause.
            let shown = if e.is::<device::Busy>() {
                app.status_message.chars().count()
            } else {
                app.status_message
                    .find("OFF.")
                    .map_or(usize::MAX, |at| at + 4)
            };
            assert!(shown <= STATUS_FIT, "{}", app.status_message);
        }
        // The live poll's first mute read after it fits too (`poll_live()`).
        let read = format!("{STATE_UNREAD_HINT} Mute read: OFF.");
        assert!(read.chars().count() <= STATUS_FIT, "{read}");
    }

    /// A device that can't be opened again says why on an 80-column status
    /// bar, on every model: the cause comes right after the model's name.
    #[test]
    fn reopen_failure_status_shows_its_cause() {
        // As `reopen()` gives `open_hid()`'s error, its two lines joined.
        let real = "Cannot open device: hidapi error: Failed to open a device with path \
            '/dev/hidraw12': Permission denied Hint: ensure the udev rule is installed, \
            or run with sudo.";
        for (cause, shown) in [
            (
                "Permission denied (os error 13)",
                "Permission denied (os error 13)",
            ),
            (real, "Permission denied"),
        ] {
            for model in MODELS {
                let status = reopen_failed_status(model, &anyhow::anyhow!("{cause}"));
                // The cause shows whole; "Retrying automatically." may be cut.
                let cause_end = status
                    .find(&format!(": {shown}."))
                    .map_or(usize::MAX, |at| {
                        status[..at].chars().count() + shown.len() + 3
                    });
                assert!(cause_end <= STATUS_FIT, "{status}");
                assert!(!status.contains(".."), "{status}");
                assert!(status.ends_with("Retrying automatically."), "{status}");
            }
        }
        // The picker's, from `open_path()`: two lines, and the path named twice.
        let picker = open_failed_status(&anyhow::anyhow!(
            "Cannot open /dev/hidraw12: hidapi error: failed to open device with path \
             /dev/hidraw12: Permission denied (os error 13)\nHint: ensure the udev rule is \
             installed, or run with sudo."
        ));
        assert_eq!(
            picker,
            "Can't open: Permission denied (os error 13). Hint: ensure the udev rule is \
             installed, or run with sudo."
        );
        // Unplugged while listed: the key that helps, in full.
        let gone = open_failed_status(&device::NotListed("/dev/hidraw3".into()).into());
        assert_eq!(gone, "It's no longer connected. Press r to rescan.");
        // Several devices it could be: what to do, in full on every model.
        let several = anyhow::Error::new(device::Ambiguous("more than one".into()));
        for model in MODELS {
            let status = reopen_failed_status(model, &several);
            assert!(status.contains("unplug the others"), "{status}");
            assert!(status.chars().count() <= STATUS_FIT, "{status}");
        }
    }

    /// A dropped click never pushes "press r" off an 80-column status bar,
    /// and is noted once however many clicks are dropped.
    #[test]
    fn a_dropped_click_keeps_the_press_r_hint_in_view() {
        let mut app = App::default();
        app.set_err(busy_status(&format!("not sent, {BUSY_MUTE_OFF}")));
        app.state_unread = true;
        let busy = app.status_message.clone();
        note_stale_mouse(&mut app, MouseEventKind::Down(MouseButton::Left));
        assert_eq!(app.status_message, busy);
        assert!(app.status_is_error);
        // Read, a long status gets the note first; a short one after it.
        app.state_unread = false;
        note_stale_mouse(&mut app, MouseEventKind::ScrollUp);
        assert_eq!(app.status_message, format!("{STALE_MOUSE_NOTE} {busy}"));
        note_stale_mouse(&mut app, MouseEventKind::ScrollUp);
        assert_eq!(app.status_message, format!("{STALE_MOUSE_NOTE} {busy}"));
        app.set_ok("Gain → 30.0 dB");
        note_stale_mouse(&mut app, MouseEventKind::Down(MouseButton::Left));
        assert_eq!(
            app.status_message,
            format!("Gain → 30.0 dB {STALE_MOUSE_NOTE}")
        );
        assert!(!app.status_is_error);
    }

    /// `r` on a busy device sent nothing, so it doesn't say "try again" about
    /// a write; the settings shown are still the ones read, which `refresh()`
    /// marks unread (`refresh-while-busy-shows-mute-off`).
    #[test]
    fn a_busy_refresh_says_to_press_r_again() {
        let mut app = App {
            device_model: DeviceModel::Mvx2uGen2,
            device_connected: true,
            ..App::default()
        };
        let busy = anyhow::Error::new(device::Busy);
        recover_from_failure(&mut app, &None, &DeviceAction::Refresh, None, &busy);
        assert_eq!(
            app.status_message,
            format!("{}: nothing read. Press r to retry.", device::Busy)
        );
        assert!(app.device_connected);
    }

    /// A mode switch or an MV7 preset load lands under its own lock, and the
    /// full re-read after it is a second exchange. Busy there must not put back
    /// the values from before, which the mic no longer has: the screen keeps
    /// what was written, marked unread, the status says why, and nothing waits
    /// on the lock again. Only a Muted shows OFF, and the status says so.
    #[test]
    fn a_busy_re_read_after_a_landed_write_keeps_what_was_written() {
        let state = |mode, gain_tenths| DeviceState {
            mode,
            gain_tenths,
            ..DeviceState::default()
        };
        for (model, action, before, written, note) in [
            (
                DeviceModel::Mvx2u,
                DeviceAction::SetMode(InputMode::Manual),
                state(InputMode::Auto, 300),
                state(InputMode::Manual, 300),
                mode_switched_note(InputMode::Manual),
            ),
            (
                DeviceModel::Mv7,
                DeviceAction::LoadPreset(0),
                state(InputMode::Auto, 300),
                state(InputMode::Auto, 100),
                "Loaded \"Talk\", but the read after it failed".into(),
            ),
        ] {
            let fake = FakeDevice::new(model);
            let device = Some(fake.open());
            let mut app = App {
                device_model: model,
                device_connected: true,
                device_state: written.clone(),
                ..App::default()
            };
            let start = fake.log_len();
            let status = format!("{note} — press r to retry. {}.", device::Busy);
            let busy = anyhow::Error::new(device::Busy).context(WriteLanded(note.clone()));
            recover_from_failure(&mut app, &device, &action, Some(before.clone()), &busy);
            assert_eq!(app.device_state, written, "{model:?}");
            assert!(app.state_unread && app.device_connected, "{model:?}");
            assert!(fake.log_since(start).is_empty(), "{model:?}: re-read");
            assert_eq!(app.status_message, status, "{model:?}");

            app.device_state.muted = true;
            recover_from_failure(&mut app, &device, &action, Some(before), &busy);
            assert_eq!(app.device_state, written, "{model:?}");
            assert_eq!(app.mute_unconfirmed, Some(true), "{model:?}");
            let hinted = format!("{note}{LANDED_MUTE_HINT}");
            assert_eq!(
                app.status_message,
                format!("{hinted} {}.", device::Busy),
                "{model:?}"
            );
            assert!(hinted.chars().count() <= STATUS_FIT, "{hinted}");
        }
    }

    /// Load `slot` on `fake` the way the Presets tab does, from a shown state
    /// that may be stale, and return what the device then has.
    fn load_on_fake(fake: &FakeDevice, slot: &PresetSlot, shown: DeviceState) -> DeviceState {
        let device = Some(fake.open());
        let model = fake.model();
        let mut state = shown;
        let write_monitor_mix = apply_preset_to_state(slot, &mut state, model);
        apply_preset_to_device(&device, slot, &state, model, write_monitor_mix).expect("load");
        let dev = device.as_ref().expect("device");
        dev.get_state().expect("readback").state
    }

    #[test]
    fn unread_mute_button_is_never_saved_loaded_or_written() {
        let model = DeviceModel::Mv7Plus;
        let fake = FakeDevice::new(model);
        fake.faults_mut(|faults| faults.refused_get = Some("MUTE_BUTTON".into()));
        let mut device = Some(fake.open());
        let readback = device
            .as_ref()
            .expect("device")
            .get_state()
            .expect("readback");
        assert_eq!(readback.state.mute_btn_disabled, None);
        assert_eq!(readback.state.gain_tenths, 240);
        assert_eq!(readback.state.factory_serial, "FAKE0001");
        // The fake's firmware isn't one known to predate the setting, so this
        // is a read failure the status bar reports.
        assert_eq!(readback.skipped.len(), 1);
        assert!(readback.skipped[0].contains("Mute Button"));

        let saved = PresetSlot::from_device_state("Unknown button", &readback.state, model);
        assert_eq!(saved.mute_btn_disabled, None);
        let mut app = App {
            device_model: model,
            device_state: readback.state,
            focus: app::Focus::MuteBtnDisable,
            ..App::default()
        };
        let start = fake.log_len();
        assert!(app.toggle_focused().is_none());
        assert_eq!(
            app.status_message,
            "Mute Button unavailable: its state could not be read"
        );
        // With nothing read yet, the real fix is a readback, so say that instead.
        app.state_unread = true;
        assert!(app.toggle_focused().is_none());
        assert_eq!(app.status_message, STATE_UNREAD_HINT);
        app.state_unread = false;
        apply_action(
            &mut app,
            &mut device,
            DeviceAction::SetMv6MuteBtnDisable(true),
            None,
        );
        assert!(fake.log_since(start).is_empty());

        let slot = PresetSlot {
            mute_btn_disabled: Some(true),
            ..saved
        };
        apply_preset_to_state(&slot, &mut app.device_state, model);
        assert_eq!(app.device_state.mute_btn_disabled, None);
        assert_eq!(
            unread_note(&slot, &app.device_state, false, model),
            " Mute Button not loaded: its state could not be read."
        );
        let old_firmware = DeviceState {
            firmware_version: "1.3.0.13".into(),
            ..app.device_state.clone()
        };
        assert_eq!(
            unread_note(&slot, &old_firmware, false, model),
            " Mute Button not loaded: it needs firmware 1.4.0+."
        );
        // A model without the setting reads none, and has nothing to load it into.
        assert_eq!(
            unread_note(&slot, &old_firmware, false, DeviceModel::Mvx2u),
            ""
        );
        apply_preset_to_device(&device, &slot, &app.device_state, model, true)
            .expect("load other settings");
        assert!(!fake.log_since(start).iter().any(|packet| {
            matches!(&packet.kind, fake_hid::PacketKind::Set { feature, .. }
                if feature == "MUTE_BUTTON")
        }));
        fake.faults_mut(|faults| faults.refused_get = None);
        let state = device
            .as_ref()
            .expect("device")
            .get_state()
            .expect("readback")
            .state;
        assert_eq!(state.mute_btn_disabled, Some(false));
        assert_eq!(unread_note(&slot, &state, false, model), "");
    }

    /// An unread Playback Level (the MV6's optional read, #99) holds a
    /// default: the TUI must not step from it, write it or load it.
    #[test]
    fn unread_playback_level_is_never_stepped_or_loaded() {
        let model = DeviceModel::Mv6;
        let fake = FakeDevice::new(model);
        fake.faults_mut(|faults| faults.refused_get = Some("PLAYBACK_LEVEL".into()));
        let mut device = Some(fake.open());
        let mut app = App {
            device_model: model,
            device_connected: true,
            focus: app::Focus::PlaybackMix,
            ..App::default()
        };
        reload_state(&mut app, device.as_ref().expect("device")).expect("the rest reads");
        assert!(app.playback_unread());
        let shown = app.device_state.playback_mix;

        let start = fake.log_len();
        assert!(app.adjust_focused(1).is_none());
        assert_eq!(app.device_state.playback_mix, shown);
        assert_eq!(
            app.status_message,
            "Playback Level unavailable: its state could not be read"
        );
        apply_action(
            &mut app,
            &mut device,
            DeviceAction::SetMv7PlaybackMix(40),
            None,
        );
        let writes_playback = |packets: &[fake_hid::Packet]| {
            packets.iter().any(|packet| {
                matches!(&packet.kind, fake_hid::PacketKind::Set { feature, .. }
                    if feature == "PLAYBACK_LEVEL")
            })
        };
        assert!(fake.log_since(start).is_empty());

        let slot = PresetSlot {
            playback_mix: 60,
            ..PresetSlot::from_device_state("Saved", &app.device_state, model)
        };
        app.presets[0] = Some(slot);
        apply_action(&mut app, &mut device, DeviceAction::LoadPreset(0), None);
        assert!(!writes_playback(&fake.log_since(start)));
        assert_eq!(app.device_state.playback_mix, shown);
        assert!(
            app.status_message
                .ends_with(" Playback Level not loaded: its state could not be read."),
            "{}",
            app.status_message
        );
        // The stored preset keeps its value for a device that answers.
        assert_eq!(
            app.presets[0].as_ref().map(|slot| slot.playback_mix),
            Some(60)
        );
    }

    /// The MV7's Limiter block is unconfirmed on hardware: a mic that doesn't
    /// answer it still reads back, and the Limiter alone stays unknown.
    #[test]
    fn unread_mv7_limiter_is_never_saved_loaded_or_written() {
        let model = DeviceModel::Mv7;
        let unanswered = DeviceState {
            limiter_enabled: None,
            ..FakeDevice::seed_state(model)
        };
        let fake = FakeDevice::with_state(model, unanswered);
        let mut device = Some(fake.open());
        let readback = device
            .as_ref()
            .expect("device")
            .get_state()
            .expect("readback");
        assert_eq!(readback.state.limiter_enabled, None);
        assert_eq!(readback.state.gain_tenths, 240);
        assert_eq!(readback.skipped.len(), 1);
        assert!(readback.skipped[0].contains("getBlock 1F"));

        let saved = PresetSlot::from_device_state("Unknown limiter", &readback.state, model);
        assert_eq!(saved.limiter_enabled, None);
        let mut app = App {
            device_model: model,
            device_state: readback.state,
            focus: app::Focus::Limiter,
            ..App::default()
        };
        let start = fake.log_len();
        assert!(app.toggle_focused().is_none());
        assert_eq!(
            app.status_message,
            "Limiter unavailable: its state could not be read"
        );
        apply_action(&mut app, &mut device, DeviceAction::SetLimiter(true), None);
        assert!(fake.log_since(start).is_empty());

        let slot = PresetSlot {
            limiter_enabled: Some(true),
            ..saved
        };
        let write_monitor_mix = apply_preset_to_state(&slot, &mut app.device_state, model);
        assert_eq!(app.device_state.limiter_enabled, None);
        let outcome =
            apply_preset_to_device(&device, &slot, &app.device_state, model, write_monitor_mix)
                .expect("load other settings");
        assert_eq!(
            unread_note(&slot, &app.device_state, outcome.limiter_unread, model),
            " Limiter not loaded: its state could not be read."
        );
        assert!(!fake.log_since(start).iter().any(|packet| {
            matches!(&packet.kind, fake_hid::PacketKind::Text { line, .. }
                if line.starts_with("setBlock 1F"))
        }));

        // A mic that answers reads back and loads the Limiter like any setting.
        let fake = FakeDevice::new(model);
        let state = load_on_fake(&fake, &slot, DeviceState::default());
        assert_eq!(state.limiter_enabled, Some(true));
    }

    #[test]
    fn a_preset_leaves_settings_it_did_not_save_on_the_device() {
        // An MVX2U Gen 2 preset has no Mute Button or Denoiser level. The shown
        // state is stale (defaults), but the MV6 Gen 2 keeps its own values.
        let gen2 =
            PresetSlot::from_device_state("Gen 2", &DeviceState::default(), DeviceModel::Mvx2uGen2);
        let mv6_gen2 = FakeDevice::with_state(
            DeviceModel::Mv6Gen2,
            DeviceState {
                mute_btn_disabled: Some(true),
                denoiser_level: 80,
                ..FakeDevice::seed_state(DeviceModel::Mv6Gen2)
            },
        );
        let after = load_on_fake(&mv6_gen2, &gen2, DeviceState::default());
        assert_eq!(after.mute_btn_disabled, Some(true));
        assert_eq!(after.denoiser_level, 80);

        // Its EQ bands carry no on/off switch, which only the Gen 1 has.
        let gen1 = FakeDevice::with_state(
            DeviceModel::Mvx2u,
            DeviceState {
                eq_bands: [EqBand {
                    enabled: true,
                    gain_db: 0,
                }; 5],
                ..FakeDevice::seed_state(DeviceModel::Mvx2u)
            },
        );
        let after = load_on_fake(&gen1, &gen2, DeviceState::default());
        assert!(after.eq_bands.iter().all(|band| band.enabled));

        // The MV7 builds the preset on its own readback: an MV7+ preset has no
        // EQ preset, so the mic keeps Presence Boost however stale the screen is.
        // In Manual, as the MV7 writes its EQ only there.
        let manual = DeviceState {
            mode: InputMode::Manual,
            ..DeviceState::default()
        };
        let mv7plus = PresetSlot::from_device_state("MV7+", &manual, DeviceModel::Mv7Plus);
        let mv7 = FakeDevice::with_state(
            DeviceModel::Mv7,
            DeviceState {
                eq_preset: EqPreset::PresenceBoost,
                ..FakeDevice::seed_state(DeviceModel::Mv7)
            },
        );
        let after = load_on_fake(&mv7, &mv7plus, DeviceState::default());
        assert_eq!(after.eq_preset, EqPreset::PresenceBoost);
    }

    /// Hand-edited partial MV7+ presets must write each Reverb and LED field
    /// independently: saving one must send its SET even without `reverb_on_output`
    /// or `led_behavior`, and must never overwrite unsaved siblings from stale
    /// UI state.
    #[test]
    fn mv7_plus_partial_preset_writes_only_saved_reverb_and_led_fields() {
        let model = DeviceModel::Mv7Plus;
        let pulsing_custom = format!("{:02x}", protocol::LedPulsingTheme::Custom.as_byte());
        let cases = [
            ("reverb_on_output = false", "REVERB_OUTPUT", None),
            ("reverb_monitoring = false", "REVERB_MONITOR", None),
            ("reverb_type = \"studio\"", "REVERB_TYPE", None),
            ("reverb_intensity = 85", "REVERB_INTENSITY", None),
            ("reverb_intensity = 150", "REVERB_INTENSITY", Some("100")),
            ("led_behavior = \"pulsing\"", "LED_BEHAVIOR", None),
            ("led_brightness = \"low\"", "LED_BRIGHTNESS", None),
            ("led_live_theme = \"fruity\"", "LED_LIVE_THEME", None),
            ("led_solid_theme = \"shure\"", "LED_SOLID_THEME", None),
            (
                "led_pulsing_theme = \"custom\"",
                "LED_PULSING_THEME",
                // Write-only on the MV7+, so the fake logs the hex value byte.
                Some(pulsing_custom.as_str()),
            ),
            ("led_solid_rgb = [11, 22, 33]", "LED_SOLID_COLOR", None),
            ("led_pulsing_rgb = [44, 55, 66]", "LED_PULSING_COLOR", None),
            ("led_live_edge_rgb = [77, 88, 99]", "LED_LIVE_EDGE", None),
            (
                "led_live_middle_rgb = [101, 102, 103]",
                "LED_LIVE_MIDDLE",
                None,
            ),
            (
                "led_live_interior_rgb = [104, 105, 106]",
                "LED_LIVE_INTERIOR",
                None,
            ),
        ];

        for (field_toml, expected_feature, expected_value) in cases {
            let toml_text =
                format!("name = \"Partial\"\ngain_db = 24.0\nmode = \"manual\"\n{field_toml}\n");
            let slot: PresetSlot = toml::from_str(&toml_text).expect("parse partial preset");

            let fake = FakeDevice::with_state(model, distinct_state());
            let device = Some(fake.open());
            let dev = device.as_ref().expect("device");
            let before = dev.get_state().expect("initial readback").state;

            // Load from a stale shown state (defaults differ from `distinct_state()`
            // on every Reverb and LED field) so any stray write clobbers the fake.
            let mut shown = DeviceState::default();
            let start = fake.log_len();
            let write_monitor_mix = apply_preset_to_state(&slot, &mut shown, model);
            apply_preset_to_device(&device, &slot, &shown, model, write_monitor_mix).expect("load");

            let reverb_or_led_sets: Vec<(String, String)> = fake
                .log_since(start)
                .into_iter()
                .filter_map(|packet| match packet.kind {
                    fake_hid::PacketKind::Set {
                        feature,
                        value,
                        applied,
                    } if feature.starts_with("REVERB_") || feature.starts_with("LED_") => {
                        assert!(applied, "{field_toml}: {feature} was ignored");
                        let value = match value {
                            serde_json::Value::String(text) => text,
                            other => other.to_string(),
                        };
                        Some((feature, value))
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(
                reverb_or_led_sets.len(),
                1,
                "{field_toml}: expected only {expected_feature}, got {reverb_or_led_sets:?}"
            );
            assert_eq!(reverb_or_led_sets[0].0, expected_feature, "{field_toml}");
            if let Some(expected_val) = expected_value {
                assert_eq!(reverb_or_led_sets[0].1, expected_val, "{field_toml}");
            }

            let after = dev.get_state().expect("post-load readback").state;
            let mut expected = before;
            apply_preset_to_state(&slot, &mut expected, model);
            assert_eq!(
                after.reverb_on_output, expected.reverb_on_output,
                "{field_toml}"
            );
            assert_eq!(
                after.reverb_monitoring, expected.reverb_monitoring,
                "{field_toml}"
            );
            assert_eq!(after.reverb_type, expected.reverb_type, "{field_toml}");
            assert_eq!(
                after.reverb_intensity, expected.reverb_intensity,
                "{field_toml}"
            );
            assert_eq!(after.led_behavior, expected.led_behavior, "{field_toml}");
            assert_eq!(
                after.led_brightness, expected.led_brightness,
                "{field_toml}"
            );
            assert_eq!(
                after.led_live_theme, expected.led_live_theme,
                "{field_toml}"
            );
            assert_eq!(
                after.led_solid_theme, expected.led_solid_theme,
                "{field_toml}"
            );
            assert_eq!(after.led_solid_rgb, expected.led_solid_rgb, "{field_toml}");
            assert_eq!(
                after.led_pulsing_rgb, expected.led_pulsing_rgb,
                "{field_toml}"
            );
            assert_eq!(
                after.led_live_edge_rgb, expected.led_live_edge_rgb,
                "{field_toml}"
            );
            assert_eq!(
                after.led_live_middle_rgb, expected.led_live_middle_rgb,
                "{field_toml}"
            );
            assert_eq!(
                after.led_live_interior_rgb, expected.led_live_interior_rgb,
                "{field_toml}"
            );
        }
    }

    #[test]
    fn cli_parses_mute_status_and_preset_slot() {
        let cli = Cli::try_parse_from(["shurectl", "--mute", "status"]).expect("mute status");
        assert_eq!(cli.mute, Some(MuteAction::Status));
        let cli = Cli::try_parse_from(["shurectl", "--preset", "4"]).expect("preset 4");
        assert_eq!(cli.preset, Some(4));
        for bad in [["shurectl", "--preset", "0"], ["shurectl", "--preset", "5"]] {
            assert!(
                Cli::try_parse_from(bad).is_err(),
                "{bad:?} must be rejected"
            );
        }
        assert!(Cli::try_parse_from(["shurectl", "--preset", "1", "--mute"]).is_err());
    }

    fn device_name_focused(model: DeviceModel, name: &str) -> App {
        let mut app = App {
            device_model: model,
            active_tab: app::Tab::Info,
            focus: app::Focus::DeviceName,
            ..App::default()
        };
        app.device_state.device_name = name.to_owned();
        app
    }

    #[test]
    fn empty_device_name_is_rejected() {
        let mut app = device_name_focused(DeviceModel::Mvx2uGen2, "Unknown");
        handle_key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(
            app.name_draft.is_empty(),
            "\"Unknown\" is not a name to edit"
        );
        assert!(handle_key(&mut app, KeyCode::Enter, KeyModifiers::NONE).is_none());
        assert!(!app.editing_device_name);
        assert!(app.status_is_error);

        // Spaces alone are also rejected and leave the existing name intact.
        app.device_state.device_name = "Studio".into();
        app.status_is_error = false;
        handle_key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        for _ in 0.."Studio".len() {
            handle_key(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
        }
        for _ in 0..3 {
            handle_key(&mut app, KeyCode::Char(' '), KeyModifiers::NONE);
        }
        assert!(handle_key(&mut app, KeyCode::Enter, KeyModifiers::NONE).is_none());
        assert!(!app.editing_device_name);
        assert!(app.name_draft.is_empty());
        assert!(app.status_is_error);
        assert_eq!(app.status_message, "The device name can't be empty.");
        assert_eq!(app.device_state.device_name, "Studio");
    }

    /// A preset name takes 40 characters of any kind, not 40 bytes, and an
    /// empty or blank one is refused, keeping the name the file has.
    #[test]
    fn preset_names_count_characters_and_cannot_be_blank() {
        let mut app = App {
            active_tab: app::Tab::Presets,
            ..App::default()
        };
        app.presets[0] = Some(PresetSlot::from_device_state(
            "Voice",
            &app.device_state,
            app.device_model,
        ));
        let edit = |app: &mut App| {
            app.editing_preset_name = true;
            app.editing_preset_index = 0;
            app.name_draft.clear();
        };
        edit(&mut app);
        for _ in 0..PRESET_NAME_MAX_CHARS + 5 {
            handle_key(&mut app, KeyCode::Char('é'), KeyModifiers::NONE);
        }
        assert_eq!(app.name_draft.chars().count(), PRESET_NAME_MAX_CHARS);

        edit(&mut app);
        handle_key(&mut app, KeyCode::Char(' '), KeyModifiers::NONE);
        assert!(handle_key(&mut app, KeyCode::Enter, KeyModifiers::NONE).is_none());
        assert!(app.status_is_error && !app.editing_preset_name);
        assert_eq!(
            app.presets[0].as_ref().map(|slot| slot.name.as_str()),
            Some("Voice")
        );
    }

    /// Saving over an unreadable preset slot tells the user how to delete it
    /// from where focus actually is, and both hints fit an 80-column bar: on
    /// the name row `d` and `Delete` do nothing, so the hint names `↓` first.
    #[test]
    fn unreadable_preset_refusal_matches_the_focused_row() {
        for slot in 0..presets::PRESET_COUNT {
            for on_actions in [false, true] {
                let note = unreadable_preset_note(slot, on_actions);
                assert!(
                    ratatui::text::Span::raw(note.as_str()).width() <= STATUS_FIT,
                    "{note}"
                );
            }
        }
        let mut app = App {
            active_tab: app::Tab::Presets,
            focus: app::Focus::PresetName(0),
            ..App::default()
        };
        app.preset_problems[0] = Some(PresetProblem::File("line 1: broken".to_string()));

        assert!(handle_key(&mut app, KeyCode::Char('s'), KeyModifiers::NONE).is_none());
        assert!(app.status_is_error);
        assert_eq!(
            app.status_message,
            "Preset 1's file couldn't be read. Press ↓, then d to delete, then s to save."
        );
        for key in [KeyCode::Char('d'), KeyCode::Delete] {
            assert!(handle_key(&mut app, key, KeyModifiers::NONE).is_none());
        }

        assert!(handle_key(&mut app, KeyCode::Down, KeyModifiers::NONE).is_none());
        assert_eq!(app.focus, app::Focus::PresetActions(0));
        assert!(handle_key(&mut app, KeyCode::Char('s'), KeyModifiers::NONE).is_none());
        assert!(app.status_is_error);
        assert_eq!(
            app.status_message,
            "Preset 1's file couldn't be read. Press d to delete it, then s to save."
        );
        for key in [KeyCode::Char('d'), KeyCode::Delete] {
            assert!(matches!(
                handle_key(&mut app, key, KeyModifiers::NONE),
                Some(DeviceAction::DeletePreset(0))
            ));
        }
    }

    /// A Factory Reset prompt or a rename open when a reconnect's readback
    /// fails is cancelled: the Mute-only screen doesn't show it, so the Enter
    /// meant for Mute must not confirm it. Neither can start again until the
    /// settings are read.
    #[test]
    fn a_failed_reconnect_cancels_what_its_screen_hides() {
        let read_failed = anyhow::anyhow!("no usable reply");
        for pending in [0, 1] {
            let mut app = App {
                device_model: DeviceModel::Mvx2uGen2,
                active_tab: app::Tab::Info,
                focus: app::Focus::FactoryReset,
                ..App::default()
            };
            if pending == 0 {
                app.confirming_factory_reset = true;
            } else {
                app.focus = app::Focus::DeviceName;
                app.editing_device_name = true;
                app.name_draft = "Studio".into();
            }
            mark_never_read(&mut app, "", &read_failed);
            assert!(!app.editing_name() && !app.confirming_factory_reset);
            // `r` is held back with the rest, so the status says Esc first.
            recover_from_failure(
                &mut app,
                &None,
                &DeviceAction::Reconnect,
                None,
                &read_failed,
            );
            assert!(
                app.status_message.contains("Press Esc, then r to retry"),
                "{}",
                app.status_message
            );
            // The live poll found the mic muted before the user's next keys.
            app.device_state.muted = true;
            // Typing still meant for it is ignored, saying so, so a `q`
            // doesn't quit; the Enter meant to confirm or save sends nothing,
            // where toggling Mute would unmute the mic.
            assert!(handle_key(&mut app, KeyCode::Char('q'), KeyModifiers::NONE).is_none());
            assert!(!app.should_quit && app.status_message == INPUT_CUT_SHORT_NOTE);
            assert!(handle_key(&mut app, KeyCode::Enter, KeyModifiers::NONE).is_none());
            assert!(app.device_state.muted && !app.input_cut_short, "{pending}");
            // After it, Enter is the Mute control's again.
            assert!(matches!(
                handle_key(&mut app, KeyCode::Enter, KeyModifiers::NONE),
                Some(DeviceAction::SetMute(false))
            ));
        }
        for focus in [app::Focus::FactoryReset, app::Focus::DeviceName] {
            let mut app = App {
                device_model: DeviceModel::Mvx2uGen2,
                active_tab: app::Tab::Info,
                focus,
                state_unread: true,
                ..App::default()
            };
            assert!(handle_key(&mut app, KeyCode::Enter, KeyModifiers::NONE).is_none());
            assert!(
                !app.confirming_factory_reset && !app.editing_device_name,
                "{focus:?}"
            );
            assert!(app.status_message.contains(STATE_UNREAD_HINT), "{focus:?}");
        }
    }

    /// Releasing a mouse button pressed before a failed reconnect cut a prompt
    /// or name edit short (or dragging, moving or scrolling sideways) must not
    /// silently clear `input_cut_short`; only intentional clicks and vertical
    /// wheel steps do.
    #[test]
    fn only_clicks_and_vertical_scroll_clear_input_cut_short() {
        let now = Instant::now();
        let hits = mouse::HitMap::default();
        let read_failed = anyhow::anyhow!("no usable reply");
        let make_app = || {
            let mut app = App {
                device_model: DeviceModel::Mvx2uGen2,
                active_tab: app::Tab::Info,
                focus: app::Focus::DeviceName,
                editing_device_name: true,
                name_draft: "Studio".into(),
                ..App::default()
            };
            mark_never_read(&mut app, "", &read_failed);
            app.device_state.muted = true;
            assert!(app.input_cut_short);
            app
        };
        let mouse_ev = |kind| {
            Some(Event::Mouse(MouseEvent {
                kind,
                column: 0,
                row: 0,
                modifiers: KeyModifiers::NONE,
            }))
        };

        let passive = [
            MouseEventKind::Up(MouseButton::Left),
            MouseEventKind::Up(MouseButton::Right),
            MouseEventKind::Up(MouseButton::Middle),
            MouseEventKind::Drag(MouseButton::Left),
            MouseEventKind::Drag(MouseButton::Right),
            MouseEventKind::Drag(MouseButton::Middle),
            MouseEventKind::Moved,
            MouseEventKind::ScrollLeft,
            MouseEventKind::ScrollRight,
        ];
        let mut app = make_app();
        let mut device = None;
        let mut loop_state = LoopState::new(now);
        for kind in passive {
            step(
                &mut app,
                &mut device,
                &hits,
                true,
                mouse_ev(kind),
                now,
                &mut loop_state,
            );
            assert!(app.input_cut_short, "{kind:?} should keep input_cut_short");
        }
        // Enter after a button release still hits the guard instead of unmuting.
        step(
            &mut app,
            &mut device,
            &hits,
            true,
            Some(Event::Key(KeyEvent::new(
                KeyCode::Enter,
                KeyModifiers::NONE,
            ))),
            now,
            &mut loop_state,
        );
        assert!(app.device_state.muted && !app.input_cut_short);

        // Below MIN_SIZE mouse events are dropped and keep input_cut_short.
        let mut too_small = make_app();
        let mut loop_state = LoopState::new(now);
        step(
            &mut too_small,
            &mut device,
            &hits,
            false,
            mouse_ev(MouseEventKind::Down(MouseButton::Left)),
            now,
            &mut loop_state,
        );
        assert!(too_small.input_cut_short);

        let intentional = [
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::Down(MouseButton::Right),
            MouseEventKind::Down(MouseButton::Middle),
            MouseEventKind::ScrollUp,
            MouseEventKind::ScrollDown,
        ];
        for kind in intentional {
            let mut app = make_app();
            let mut loop_state = LoopState::new(now);
            step(
                &mut app,
                &mut device,
                &hits,
                true,
                mouse_ev(kind),
                now,
                &mut loop_state,
            );
            assert!(
                !app.input_cut_short,
                "{kind:?} should clear input_cut_short"
            );
        }
    }

    #[test]
    fn losing_the_device_or_mode_readback_clears_pending_confirmations() {
        let mut app = App {
            device_model: DeviceModel::Mv7Plus,
            device_connected: true,
            confirming_factory_reset: true,
            confirming_preset_load: Some(0),
            editing_device_name: true,
            name_draft: "Studio".into(),
            ..App::default()
        };
        forget_on_loss(&mut app);
        assert!(!app.device_connected);
        assert!(!app.confirming_factory_reset);
        assert_eq!(app.confirming_preset_load, None);
        // Remembered for a failed readback, but keys work while it's lost.
        assert!(app.prompt_closed_by_device);
        assert!(!app.input_cut_short);
        // Name drafts intentionally survive disconnect so the user can commit
        // once the device reconnects.
        assert!(app.editing_device_name);
        assert_eq!(app.name_draft, "Studio");

        // A mode switch seen by the live poll clears both confirmations whether
        // the re-read succeeds (status announces the mode change) or fails
        // (settings become unread and `r` must not be swallowed).
        for refused_get in [None, Some("GAIN")] {
            let fake = FakeDevice::with_state(
                DeviceModel::Mv7Plus,
                DeviceState {
                    mode: InputMode::Auto,
                    ..FakeDevice::seed_state(DeviceModel::Mv7Plus)
                },
            );
            let device = Some(fake.open());
            let mut app = App {
                device_model: DeviceModel::Mv7Plus,
                device_connected: true,
                confirming_factory_reset: true,
                confirming_preset_load: Some(0),
                ..App::default()
            };
            app.device_state.mode = InputMode::Manual;
            fake.faults_mut(|faults| faults.refused_get = refused_get.map(str::to_string));
            let _ = poll_live(&mut app, &device);
            assert_eq!(app.state_unread, refused_get.is_some());
            assert!(!app.confirming_factory_reset);
            assert_eq!(app.confirming_preset_load, None);
            // The device is still connected either way, so nothing is left
            // for a later failed readback to hold back.
            assert!(!app.prompt_closed_by_device);
            assert!(!app.input_cut_short);
        }
    }

    /// A name set elsewhere may hold characters shurectl can't send: the
    /// editor opens without them, so what is typed is what is written, and a
    /// name of nothing else is refused as empty.
    #[test]
    fn renaming_starts_from_the_characters_that_can_be_sent() {
        for (name, draft) in [("Café Mic", "Caf Mic"), ("麦克风", "")] {
            let mut app = App {
                device_model: DeviceModel::Mvx2uGen2,
                active_tab: app::Tab::Info,
                focus: app::Focus::DeviceName,
                ..App::default()
            };
            app.device_state.device_name = name.to_string();
            assert!(handle_key(&mut app, KeyCode::Enter, KeyModifiers::NONE).is_none());
            assert_eq!(app.name_draft, draft);
            let action = handle_key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
            if draft.is_empty() {
                assert!(action.is_none());
                assert_eq!(app.status_message, "The device name can't be empty.");
            } else {
                assert!(matches!(action, Some(DeviceAction::RenameDevice(sent)) if sent == draft));
            }
        }
    }

    /// A failed load makes the MV7+ pulsing theme unknown only if the preset
    /// held one: nothing else in the load writes it.
    #[test]
    fn a_failed_load_forgets_only_a_pulsing_theme_it_wrote() {
        let theme = Some(protocol::LedPulsingTheme::Shure);
        for (saved, left) in [(None, theme), (theme, None)] {
            let device = Some(FakeDevice::new(DeviceModel::Mv7Plus).open());
            let mut app = App {
                device_model: DeviceModel::Mv7Plus,
                ..App::default()
            };
            app.device_state.led_pulsing_theme = saved;
            app.presets[0] = Some(PresetSlot::from_device_state(
                "",
                &app.device_state,
                DeviceModel::Mv7Plus,
            ));
            app.device_state.led_pulsing_theme = theme;
            let action = DeviceAction::LoadPreset(0);
            recover_from_failure(
                &mut app,
                &device,
                &action,
                None,
                &anyhow::anyhow!("no answer"),
            );
            assert_eq!(app.device_state.led_pulsing_theme, left, "saved {saved:?}");
        }
    }

    #[test]
    fn device_name_is_not_editable_without_rename_support() {
        let mut app = device_name_focused(DeviceModel::Mv7, "Studio");
        assert!(handle_key(&mut app, KeyCode::Enter, KeyModifiers::NONE).is_none());
        assert!(!app.editing_device_name);
    }

    /// Unsupported Info controls (notably the MV7's inert `FactoryReset`
    /// placeholder) stay a quiet no-op on Enter and Space in every connection
    /// state, never overwriting the status with a disconnected or unread error.
    #[test]
    fn unsupported_info_controls_ignore_enter_and_space_in_every_connection_state() {
        for model in [
            DeviceModel::Mvx2u,
            DeviceModel::Mvx2uGen2,
            DeviceModel::Mv6,
            DeviceModel::Mv6Gen2,
            DeviceModel::Mv7,
            DeviceModel::Mv7Plus,
        ] {
            for (focus, supported) in [
                (app::Focus::DeviceName, model.has_device_rename()),
                (
                    app::Focus::FactoryReset,
                    App {
                        device_model: model,
                        ..App::default()
                    }
                    .supports_factory_reset(),
                ),
            ] {
                for (connected, unread, expected_err) in [
                    (false, false, Some("Nothing sent:")),
                    (true, true, Some(STATE_UNREAD_HINT)),
                    (false, true, Some("Nothing sent:")),
                ] {
                    for key in [KeyCode::Enter, KeyCode::Char(' ')] {
                        let mut app = App {
                            device_model: model,
                            active_tab: app::Tab::Info,
                            focus,
                            device_connected: connected,
                            state_unread: unread,
                            ..App::default()
                        };
                        app.set_ok("Ready");
                        assert!(handle_key(&mut app, key, KeyModifiers::NONE).is_none());
                        assert!(
                            !app.editing_device_name && !app.confirming_factory_reset,
                            "{model:?} {focus:?} {key:?}"
                        );
                        if supported {
                            assert!(app.status_is_error, "{model:?} {focus:?} {key:?}");
                            if let Some(substr) = expected_err {
                                assert!(
                                    app.status_message.contains(substr),
                                    "{model:?} {focus:?} {key:?}: {}",
                                    app.status_message
                                );
                            }
                        } else {
                            assert!(
                                !app.status_is_error && app.status_message == "Ready",
                                "{model:?} {focus:?} {key:?}: {}",
                                app.status_message
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn writes_wait_until_the_device_state_is_read() {
        let mut app = App {
            state_unread: true,
            ..App::default()
        };
        app.device_state.mode = InputMode::Manual;
        app.focus = app::Focus::Gain;
        let shown = app.device_state.clone();
        assert!(handle_key(&mut app, KeyCode::Right, KeyModifiers::NONE).is_none());
        assert!(app.status_is_error);
        assert!(
            app.status_message.contains("press r"),
            "{}",
            app.status_message
        );
        assert_eq!(app.device_state, shown, "the refused change is undone");
        // Toggling the mode also moves focus; both are undone.
        app.focus = app::Focus::Mode;
        assert!(handle_key(&mut app, KeyCode::Enter, KeyModifiers::NONE).is_none());
        assert_eq!(app.device_state, shown);
        assert_eq!(app.focus, app::Focus::Mode);
        assert!(matches!(
            handle_key(&mut app, KeyCode::Char('r'), KeyModifiers::NONE),
            Some(DeviceAction::Refresh)
        ));
        // A write that skipped handle_key() (a queued wheel adjustment) is
        // refused too.
        app.set_ok("");
        apply_action(&mut app, &mut None, DeviceAction::SetGain(100), None);
        assert_eq!(app.status_message, STATE_UNREAD_HINT);
    }

    #[test]
    fn refused_note_names_the_refused_settings() {
        assert_eq!(refused_note(&[]), "");
        assert_eq!(
            refused_note(&["Mode (locked)".to_string(), "Compressor".to_string()]),
            " The MV7 refused: Mode (locked), Compressor."
        );
    }

    fn editing_preset_name(name: &str) -> App {
        let mut presets: [Option<PresetSlot>; presets::PRESET_COUNT] = Default::default();
        presets[0] = Some(PresetSlot::from_device_state(
            name,
            &protocol::DeviceState::default(),
            DeviceModel::Mvx2u,
        ));
        App {
            presets,
            editing_preset_name: true,
            editing_preset_index: 0,
            name_draft: name.to_owned(),
            ..App::default()
        }
    }

    #[test]
    fn too_small_terminal_keys_only_quit_or_cancel_and_keep_a_name_draft() {
        // `q` would be typed into the name, so it neither quits nor edits.
        let mut app = editing_preset_name("Quiet");
        app.armed_preset_action = Some((0, KeyCode::Char('d')));
        handle_key_too_small(&mut app, KeyCode::Char('q'), KeyModifiers::NONE);
        assert!(!app.should_quit);
        assert_eq!(app.name_draft, "Quiet");
        assert!(app.editing_preset_name);
        assert_eq!(app.armed_preset_action, None);
        // Nor does `q` with a modifier: only Ctrl+C quits while editing.
        for mods in [
            KeyModifiers::CONTROL,
            KeyModifiers::ALT,
            KeyModifiers::SHIFT,
        ] {
            handle_key_too_small(&mut app, KeyCode::Char('q'), mods);
            assert!(!app.should_quit, "{mods:?}");
        }
        handle_key_too_small(&mut app, KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(app.should_quit);

        // The same while keys meant for a cut-short name edit or prompt are held back.
        let mut app = App {
            input_cut_short: true,
            ..App::default()
        };
        handle_key_too_small(&mut app, KeyCode::Char('q'), KeyModifiers::NONE);
        assert!(!app.should_quit && app.input_cut_short);
        handle_key_too_small(&mut app, KeyCode::Char('Q'), KeyModifiers::SHIFT);
        assert!(!app.should_quit && app.input_cut_short);
        handle_key_too_small(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert!(!app.should_quit && app.input_cut_short);
        handle_key_too_small(&mut app, KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(app.should_quit);
        let mut app = App {
            input_cut_short: true,
            ..App::default()
        };
        handle_key_too_small(&mut app, KeyCode::Char('q'), KeyModifiers::CONTROL);
        assert!(app.should_quit);

        // Not editing, the keys that quit are the usual ones.
        let mut app = App::default();
        handle_key_too_small(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(!app.should_quit);
        for (code, mods) in [
            (KeyCode::Char('q'), KeyModifiers::NONE),
            (KeyCode::Char('q'), KeyModifiers::CONTROL),
            (KeyCode::Char('c'), KeyModifiers::CONTROL),
        ] {
            let mut app = App::default();
            handle_key_too_small(&mut app, code, mods);
            assert!(app.should_quit, "{code:?} {mods:?}");
        }
    }

    /// A Gen 1 balance of 0 (all mic) must not load as a Mic Level of 0, which
    /// mutes the mic in the headphones, and the reverse. Older presets that
    /// don't say which kind they hold load as before.
    #[test]
    fn preset_monitor_mix_loads_only_onto_the_same_kind() {
        let preset = |mic_level: Option<bool>| PresetSlot {
            monitor_mix_is_mic_level: mic_level,
            ..PresetSlot::from_device_state(
                "P",
                &protocol::DeviceState::default(),
                DeviceModel::Mvx2u,
            )
        };
        // Each case: (preset, model loaded onto, Monitor Mix applies?).
        let balance = preset(Some(false));
        let mic_level = preset(Some(true));
        let older = preset(None);
        for (slot, model, applies) in [
            (&balance, DeviceModel::Mvx2uGen2, false),
            (&mic_level, DeviceModel::Mvx2u, false),
            (&balance, DeviceModel::Mv7, true),
            (&mic_level, DeviceModel::Mv7Plus, true),
            (&older, DeviceModel::Mvx2uGen2, true),
        ] {
            let mut state = protocol::DeviceState {
                monitor_mix: 80,
                ..protocol::DeviceState::default()
            };
            assert_eq!(
                apply_preset_to_state(slot, &mut state, model),
                applies,
                "{model:?}"
            );
            // The preset holds 0; a skipped one leaves the device's 80.
            let expected = if applies { 0 } else { 80 };
            assert_eq!(state.monitor_mix, expected, "{model:?}");
        }
    }

    /// A preset saved on an MV6 with gain lock on must not freeze the gain of a
    /// model that has no Gain Lock control to undo it.
    #[test]
    fn mv6_gain_lock_preset_leaves_mv7plus_gain_adjustable() {
        let mv6_state = protocol::DeviceState {
            mode: InputMode::Manual,
            mv6_gain_locked: true,
            ..protocol::DeviceState::default()
        };
        let mut presets: [Option<PresetSlot>; presets::PRESET_COUNT] = Default::default();
        presets[0] = Some(PresetSlot::from_device_state(
            "MV6",
            &mv6_state,
            DeviceModel::Mv6,
        ));
        let mut app = App {
            device_model: DeviceModel::Mv7Plus,
            presets,
            ..App::default()
        };
        apply_action(&mut app, &mut None, DeviceAction::LoadPreset(0), None);
        assert!(
            !app.device_state.mv6_gain_locked,
            "the flag must not linger to be saved into MV7+ presets"
        );
        app.focus = app::Focus::Gain;
        assert!(!app.gain_locked());
        assert!(matches!(
            app.adjust_focused(-1),
            Some(DeviceAction::SetGain(_))
        ));
    }

    /// Without a device (demo mode) Refresh has nothing to read or reconnect.
    #[test]
    fn refresh_without_device_reports_demo_mode() {
        let mut app = App::default();
        let mut device = None;
        apply_action(&mut app, &mut device, DeviceAction::Refresh, None);
        assert!(!app.status_is_error);
        assert_eq!(app.status_message, "Demo mode — no device to refresh.");
        assert!(device.is_none());
    }

    #[test]
    fn presence_poll_marks_loss_and_reconnects_after_one_more_poll() {
        use PollStep::*;
        for (connected, present, seen_back, expected) in [
            (true, true, false, Nothing),
            (true, false, false, MarkDisconnected),
            (false, false, false, Nothing),
            (false, false, true, MarkDisconnected),
            (false, true, false, WaitForBoot),
            (false, true, true, Reconnect),
        ] {
            assert_eq!(
                poll_step(connected, present, seen_back),
                expected,
                "connected={connected} present={present} seen_back={seen_back}"
            );
        }
    }

    #[test]
    fn presence_poll_does_nothing_in_demo_mode() {
        let mut app = App::default();
        let mut seen_back = false;
        poll_presence(&mut app, &mut None, &mut seen_back);
        assert!(app.device_connected);
        assert_eq!(app.status_message, App::default().status_message);
    }

    #[test]
    fn skipped_note_is_empty_or_names_the_first_query() {
        assert_eq!(skipped_note(&[]), "");
        assert_eq!(
            skipped_note(&["Limiter: no usable reply".into()]),
            " Couldn't read Limiter: no usable reply."
        );
        assert_eq!(
            skipped_note(&["Limiter: no usable reply".into(), "Mute Button: …".into()]),
            " Couldn't read 2 settings, first Limiter: no usable reply."
        );
    }

    fn app_with_preset(model: DeviceModel, saved: protocol::DeviceState) -> App {
        let mut presets: [Option<PresetSlot>; presets::PRESET_COUNT] = Default::default();
        presets[0] = Some(PresetSlot::from_device_state("saved", &saved, model));
        App {
            device_model: model,
            presets,
            ..App::default()
        }
    }

    fn gen2_eq_state() -> protocol::DeviceState {
        let mut state = protocol::DeviceState::default();
        state.eq_bands[0].gain_db = 15;
        state.eq_bands[1].gain_db = -25;
        state
    }

    #[test]
    fn gen2_eq_preset_is_snapped_to_the_gen1_grid_on_load() {
        let mut app = app_with_preset(DeviceModel::Mvx2u, gen2_eq_state());
        apply_action(&mut app, &mut None, DeviceAction::LoadPreset(0), None);
        assert_eq!(app.device_state.eq_bands[0].gain_db, 20);
        assert_eq!(app.device_state.eq_bands[1].gain_db, -20);

        let mut app = app_with_preset(DeviceModel::Mvx2uGen2, gen2_eq_state());
        apply_action(&mut app, &mut None, DeviceAction::LoadPreset(0), None);
        assert_eq!(app.device_state.eq_bands[0].gain_db, 15);
        assert_eq!(app.device_state.eq_bands[1].gain_db, -25);
    }

    /// Loading a preset that switches the mode keeps the cursor on its slot.
    #[test]
    fn loading_a_preset_that_changes_mode_keeps_presets_focus() {
        let saved = protocol::DeviceState {
            mode: InputMode::Manual,
            ..protocol::DeviceState::default()
        };
        let mut app = App {
            active_tab: app::Tab::Presets,
            focus: app::Focus::PresetActions(0),
            ..app_with_preset(DeviceModel::Mvx2u, saved)
        };
        assert_eq!(app.device_state.mode, InputMode::Auto);
        apply_action(&mut app, &mut None, DeviceAction::LoadPreset(0), None);
        assert_eq!(app.device_state.mode, InputMode::Manual);
        assert_eq!(app.active_tab, app::Tab::Presets);
        assert_eq!(app.focus, app::Focus::PresetActions(0));
    }

    // ── Preset loads, every source on every model ─────────────────────────────

    const PRESET_LOADS_GOLDEN: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/preset-loads.golden"
    );

    const ALL_MODELS: [DeviceModel; 6] = [
        DeviceModel::Mvx2u,
        DeviceModel::Mvx2uGen2,
        DeviceModel::Mv6,
        DeviceModel::Mv6Gen2,
        DeviceModel::Mv7,
        DeviceModel::Mv7Plus,
    ];

    /// Every setting away from both `DeviceState::default()` and the fake's
    /// seed, so each one a preset saves shows up as a write when it loads.
    fn distinct_state() -> DeviceState {
        use protocol::{
            AutoGain, AutoTone, CompressorPreset, HpfFrequency, LedBehavior, LedBrightness,
            LedLiveTheme, LedPulsingTheme, LedSolidTheme, MicPosition, ReverbType,
        };
        DeviceState {
            gain_tenths: 300,
            mode: InputMode::Manual,
            auto_position: MicPosition::Far,
            auto_tone: AutoTone::Bright,
            auto_gain: AutoGain::Loud,
            muted: true,
            phantom_power: true,
            monitor_mix: 40,
            playback_mix: 60,
            limiter_enabled: Some(true),
            compressor: CompressorPreset::Medium,
            hpf: HpfFrequency::Hz75,
            eq_enabled: true,
            eq_bands: [-40, -20, 20, 40, 60].map(|gain_db| EqBand {
                enabled: true,
                gain_db,
            }),
            denoiser_enabled: true,
            popper_stopper_enabled: false,
            mute_btn_disabled: Some(true),
            tone: 3,
            mv6_gain_locked: true,
            adaptation_rate_fast: true,
            denoiser_level: 80,
            tone_advanced: true,
            reverb_on_output: true,
            reverb_monitoring: true,
            reverb_type: ReverbType::Hall,
            reverb_intensity: 70,
            led_behavior: LedBehavior::Solid,
            led_brightness: LedBrightness::Max,
            led_live_theme: LedLiveTheme::Space,
            led_solid_theme: LedSolidTheme::Custom,
            led_pulsing_theme: Some(LedPulsingTheme::Custom),
            led_solid_rgb: [1, 2, 3],
            led_pulsing_rgb: [4, 5, 6],
            led_live_edge_rgb: [7, 8, 9],
            led_live_middle_rgb: [10, 11, 12],
            led_live_interior_rgb: [13, 14, 15],
            eq_preset: EqPreset::HighPass,
            led_live_meter: false,
            led_night_mode: true,
            ..DeviceState::default()
        }
    }

    /// A preset saved now on each model, through a TOML round trip as `s`
    /// writes and reads it, then the preset files older versions wrote. Each
    /// model's preset comes from its own readback of `distinct_state()`, so a
    /// setting it can't read holds the default, as on real hardware.
    fn preset_sources() -> Vec<(String, PresetSlot)> {
        let mut sources: Vec<(String, PresetSlot)> = ALL_MODELS
            .iter()
            .map(|&model| {
                let fake = FakeDevice::with_state(model, distinct_state());
                let state = fake.open().get_state().expect("readback").state;
                let slot = PresetSlot::from_device_state("Distinct", &state, model);
                let text = toml::to_string_pretty(&slot).expect("save");
                (format!("{model:?}"), toml::from_str(&text).expect("load"))
            })
            .collect();
        for dir in [
            "presets-mvx2u-gen2",
            "presets-mv6-gen2",
            "presets-mv7plus",
            "presets-v2.9",
        ] {
            let path = format!(
                "{}/tests/fixtures/{dir}/preset_1.toml",
                env!("CARGO_MANIFEST_DIR")
            );
            let text = std::fs::read_to_string(&path).expect("fixture");
            sources.push((dir.to_string(), toml::from_str(&text).expect("parse")));
        }
        sources
    }

    /// One write a preset load sent: a binary SET's feature and value, or an
    /// MV7 command line that carries a value.
    struct PresetWrite {
        /// What may be written only once: the feature, or the MV7 command
        /// (with its block number for `setBlock`).
        setting: String,
        text: String,
    }

    /// The one setting a model writes but can't read back: the MV7+ LED
    /// pulsing theme, whose GET address aliases Config Lock.
    const WRITE_ONLY_SETTINGS: [&str; 1] = ["LED_PULSING_THEME"];

    /// Load `source` on a fake `model` the way the Presets tab does, after
    /// reading the fake's state as the TUI would. Returns the writes and any
    /// problem: a refused or ignored packet, or a SET to a setting the model
    /// doesn't read back. The fake answers every model's addresses, so its
    /// own readback is what tells which settings a model has.
    fn load_preset_writes(
        source: &PresetSlot,
        model: DeviceModel,
    ) -> (Vec<PresetWrite>, Vec<String>) {
        let fake = FakeDevice::new(model);
        let device = Some(fake.open());
        let mut state = device
            .as_ref()
            .expect("device")
            .get_state()
            .expect("readback")
            .state;
        let start = fake.log_len();
        let read: std::collections::HashSet<String> = fake
            .log_since(0)
            .into_iter()
            .filter_map(|packet| match packet.kind {
                fake_hid::PacketKind::Get { feature } => Some(feature),
                _ => None,
            })
            .collect();
        let write_monitor_mix = apply_preset_to_state(source, &mut state, model);
        apply_preset_to_device(&device, source, &state, model, write_monitor_mix).expect("load");
        let mut writes = Vec::new();
        let mut problems = Vec::new();
        for packet in fake.log_since(start) {
            match packet.kind {
                fake_hid::PacketKind::Set {
                    feature,
                    value,
                    applied,
                } => {
                    let value = match value {
                        serde_json::Value::String(text) => text,
                        other => other.to_string(),
                    };
                    if !read.contains(&feature) && !WRITE_ONLY_SETTINGS.contains(&feature.as_str())
                    {
                        problems.push(format!("a SET to {feature}, which it doesn't read back"));
                    }
                    if !applied {
                        problems.push(format!("{feature} ignored by the device"));
                    }
                    writes.push(PresetWrite {
                        text: format!("{feature}={value}"),
                        setting: feature,
                    });
                }
                fake_hid::PacketKind::Text { line, .. } if line.contains(' ') => {
                    let mut words = line.split(' ');
                    let command = words.next().unwrap_or_default();
                    if command == "getBlock" {
                        continue;
                    }
                    let setting = match command {
                        "setBlock" => format!("{command} {}", words.next().unwrap_or_default()),
                        _ => command.to_string(),
                    };
                    writes.push(PresetWrite {
                        setting,
                        text: line,
                    });
                }
                fake_hid::PacketKind::Refused { reason } => {
                    problems.push(format!("a refused packet: {reason}"));
                }
                fake_hid::PacketKind::Get { .. }
                | fake_hid::PacketKind::Confirm
                | fake_hid::PacketKind::Text { .. } => {}
            }
        }
        (writes, problems)
    }

    /// Rules every preset load keeps, whatever the preset and model.
    fn preset_load_rule_breaks(
        source: &PresetSlot,
        model: DeviceModel,
        writes: &[PresetWrite],
    ) -> Vec<String> {
        let mut breaks = Vec::new();
        let binary = model != DeviceModel::Mv7;
        if binary && writes.first().is_some_and(|write| write.setting != "MODE") {
            breaks.push("MODE is not written first".to_string());
        }
        let mut counts = std::collections::HashMap::<&str, usize>::new();
        for write in writes {
            *counts.entry(write.setting.as_str()).or_default() += 1;
        }
        for (setting, count) in counts {
            // Gain Lock is unlocked for the gain write and locked again.
            let allowed = if setting == "GAIN_LOCK" { 2 } else { 1 };
            if count > allowed {
                breaks.push(format!("{setting} written {count} times"));
            }
        }
        let is_level = |write: &PresetWrite| {
            matches!(
                write.setting.as_str(),
                "MONITOR_MIX" | "MIC_LEVEL" | "setBlock 22"
            )
        };
        let other_kind = source
            .monitor_mix_is_mic_level
            .is_some_and(|mic_level| mic_level != model.has_playback_mix());
        if let Some(position) = writes.iter().position(is_level) {
            if other_kind {
                breaks.push("Monitor Mix written from a preset of the other kind".to_string());
            }
            if position + 1 != writes.len() {
                breaks.push("Monitor Mix is not written last".to_string());
            }
        }
        breaks
    }

    /// Loads every preset source on every model: the rules above must hold,
    /// and the writes must match `tests/fixtures/preset-loads.golden`. After an
    /// intended change, regenerate with `UPDATE_GOLDEN=1` and read the diff.
    #[test]
    fn preset_loads_match_golden() {
        let mut lines = Vec::new();
        let mut breaks = Vec::new();
        for (name, source) in preset_sources() {
            for model in ALL_MODELS {
                let (writes, problems) = load_preset_writes(&source, model);
                for problem in problems
                    .into_iter()
                    .chain(preset_load_rule_breaks(&source, model, &writes))
                {
                    breaks.push(format!("{name} → {model:?}: {problem}"));
                }
                let texts: Vec<&str> = writes.iter().map(|write| write.text.as_str()).collect();
                let sent = match texts.as_slice() {
                    [] => "(no writes)".to_string(),
                    _ => texts.join(", "),
                };
                lines.push(format!("{name} → {model:?}: {sent}"));
            }
        }
        assert!(breaks.is_empty(), "{}", breaks.join("\n"));
        let actual = lines.join("\n") + "\n";
        if std::env::var_os("UPDATE_GOLDEN").is_some() {
            std::fs::write(PRESET_LOADS_GOLDEN, &actual).expect("write golden file");
            return;
        }
        // As in `renders_match_golden`: a load that changed shows as a -/+ pair
        // with the same "source → model" key, an added or removed one alone.
        let golden = std::fs::read_to_string(PRESET_LOADS_GOLDEN).unwrap_or_default();
        let golden_lines: std::collections::HashSet<&str> = golden.lines().collect();
        let actual_lines: std::collections::HashSet<&str> = actual.lines().collect();
        let mut diff: Vec<String> = golden
            .lines()
            .filter(|line| !actual_lines.contains(line))
            .map(|line| format!("- {line}"))
            .collect();
        diff.extend(
            actual
                .lines()
                .filter(|line| !golden_lines.contains(line))
                .map(|line| format!("+ {line}")),
        );
        assert!(
            diff.is_empty(),
            "preset loads changed; rerun with UPDATE_GOLDEN=1 if intended:\n{}",
            diff.join("\n")
        );
    }
}
