//! Application state and navigation logic.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use crossterm::event::KeyCode;

use crate::firmware::{FirmwareStatus, LatestFirmware};
use crate::gain_check::{GainCheck, Listening};
use crate::meter::{MeterInput, PeakWindow};
use crate::presets::{PRESET_COUNT, PresetSlot};
use crate::protocol::{
    AutoGain, AutoTone, CompressorPreset, DeviceModel, DeviceState, EqPreset, HpfFrequency,
    InputMode, LedBehavior, LedBrightness, LedLiveTheme, LedPulsingTheme, LedSolidTheme,
    MicPosition, MicPreset, ReverbType,
};

/// Which top-level tab/panel is active.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tab {
    Main,
    Eq,
    Dynamics,
    Reverb,
    Led,
    Presets,
    Info,
}

impl Tab {
    pub const ALL: [Tab; 7] = [
        Tab::Main,
        Tab::Eq,
        Tab::Dynamics,
        Tab::Reverb,
        Tab::Led,
        Tab::Presets,
        Tab::Info,
    ];

    pub fn title(&self) -> &'static str {
        match self {
            Tab::Main => " Main ",
            Tab::Eq => " EQ ",
            Tab::Dynamics => " Dynamics ",
            Tab::Reverb => " Reverb ",
            Tab::Led => " LED ",
            Tab::Presets => " Presets ",
            Tab::Info => " Info ",
        }
    }

    pub fn index(&self) -> usize {
        match self {
            Tab::Main => 0,
            Tab::Eq => 1,
            Tab::Dynamics => 2,
            Tab::Reverb => 3,
            Tab::Led => 4,
            Tab::Presets => 5,
            Tab::Info => 6,
        }
    }

    pub fn next(&self) -> Tab {
        let i = (self.index() + 1) % Self::ALL.len();
        Self::ALL[i]
    }

    pub fn prev(&self) -> Tab {
        let i = (self.index() + Self::ALL.len() - 1) % Self::ALL.len();
        Self::ALL[i]
    }
}

/// Which control within the current tab has focus.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Focus {
    // Main tab — Mode, Mute and Monitor Mix everywhere; Phantom (MVX2U Gen 1
    // and Gen 2) and Lock (MVX2U Gen 1, MV7) where the model has them
    Mode,
    Mute,
    Phantom,
    Lock,
    MonitorMix,
    // Main tab — Manual mode only
    Gain,
    // Main tab — Auto Level mode only
    AutoPosition,
    AutoTone,
    AutoGain,
    // Main tab — MV6 Gen 2 Auto Level (Target Level reuses AutoGain)
    AdaptationRate,
    // EQ tab — 5 bands (MVX2U Gen 1 and Gen 2 in Manual, MV6 Gen 2 in Advanced);
    // band enables are Gen 1 only
    EqEnable,
    EqBandSelect,
    EqBandEnable(usize),
    EqGain(usize),
    // EQ tab — Tone slider (MV6, MV6 Gen 2 in Simple, MVX2U Gen 2 in Auto, MV7+)
    Tone,
    // EQ tab — MV6 Gen 2 Simple (Tone slider) / Advanced (5 bands)
    ToneMode,
    // EQ tab — MV7 EQ preset
    EqPreset,
    // Dynamics tab — Limiter, Compressor, HPF
    Limiter,
    Compressor,
    Hpf,
    // Dynamics tab — MV6-family controls (also MVX2U Gen 2 and MV7+; the Mute
    // Button not on the MVX2U Gen 2)
    Denoiser,
    PopperStopper,
    MuteBtnDisable,
    // Main tab — Gain Lock (`has_gain_lock()`, Manual mode only)
    GainLock,
    // Main tab — the Level meter, which starts a gain check (Manual mode only)
    GainCheck,
    // Main tab — Playback Level, the second row of Monitor Mix (`has_playback_mix()`)
    PlaybackMix,
    // Main tab — MV6 Gen 2 built-in preset (Speech / Singing / Instrument)
    MicPreset,
    // Reverb tab — MV7+
    ReverbOutput,
    ReverbMonitor,
    ReverbPreset,
    ReverbIntensity,
    // LED tab — MV7+ LED controls
    LedBehavior,
    LedBrightness,
    LedTheme,
    // Color channels — only navigable when Custom theme is active
    LedSolidR,
    LedSolidG,
    LedSolidB,
    LedPulsingR,
    LedPulsingG,
    LedPulsingB,
    LedLiveEdgeR,
    LedLiveEdgeG,
    LedLiveEdgeB,
    LedLiveMiddleR,
    LedLiveMiddleG,
    LedLiveMiddleB,
    LedLiveInteriorR,
    LedLiveInteriorG,
    LedLiveInteriorB,
    // LED tab — MV7 controls
    LedLiveMeter,
    LedNightMode,
    // Presets tab — usize is slot index 0–3
    PresetName(usize),
    PresetActions(usize),
    // Info tab
    DeviceName,
    /// The Firmware row, a focus stop only while an update is available
    /// (`App::firmware_update()`): Enter opens the firmware notice.
    Firmware,
    FactoryReset,
}

/// The full TUI application state.
pub struct App {
    pub device_state: DeviceState,
    pub active_tab: Tab,
    pub focus: Focus,
    pub status_message: String,
    pub status_is_error: bool,
    pub eq_selected_band: usize,
    pub should_quit: bool,
    pub demo_mode: bool,
    /// False once the device is gone (a HID read or write failed, or the
    /// presence poll no longer sees it), until a refresh or reconnect reads it
    /// again. Meaningless in demo mode.
    pub device_connected: bool,
    /// True while `device_state` may not match the device: its settings were
    /// never read (defaults), or a failed write or reconnect left them unknown.
    /// Writes based on it are refused until a refresh reads the device.
    pub state_unread: bool,
    /// The settings were never read on this connection: the first readback
    /// failed, so `device_state` holds defaults that were never the mic's.
    /// Until a readback works the content area shows a notice instead
    /// (`ui.rs::draw_never_read()`), with Mute only where it can be sent
    /// (not when `shows_no_controls()`), and the other tabs are locked.
    pub settings_never_read: bool,
    /// The failed first readback got answers, just not usable ones
    /// (`device::ReadbackFailed`), so the never-read notice says to update the
    /// firmware: shurectl supports only the latest. Not when nothing answered.
    pub never_read_answered: bool,
    /// The firmware version that readback read, if it did, for the notice:
    /// the Info tab that shows it is locked then.
    pub never_read_firmware: Option<String>,
    /// The first readback found another shurectl holding the device: no
    /// control shows (not even Mute, which couldn't be sent either), and the
    /// live poll reads the settings the moment the device is free.
    pub waiting_for_device: bool,
    /// The optional GETs the last readback got no usable answer to, such as
    /// the MV6's unconfirmed Playback Level (#99): their fields hold defaults.
    pub unread_gets: Vec<Vec<u8>>,
    pub help_visible: bool,
    /// The firmware notice is open: the header's update badge was clicked, or
    /// `u` or Enter on the Info tab's Firmware row was pressed. Drawn and
    /// handled only while `firmware_update()` still finds an update.
    pub firmware_notice_visible: bool,
    /// Which device model is connected. Drives which controls are shown.
    pub device_model: DeviceModel,
    /// Loaded preset slots. `None` means the slot file does not exist yet.
    pub presets: [Option<PresetSlot>; PRESET_COUNT],
    /// Slots whose file couldn't be read at startup: shown as such, and `s`
    /// refuses to save over them until `d` deletes the file.
    pub preset_unreadable: [bool; PRESET_COUNT],
    /// Set to `true` while the user is typing a new name for a preset slot.
    pub editing_preset_name: bool,
    /// Which slot index is being edited (valid when `editing_preset_name` is true).
    pub editing_preset_index: usize,
    /// Set to `true` while the user is typing a new device name on the Info tab.
    pub editing_device_name: bool,
    /// Uncommitted preset or device name; nothing changes until Enter.
    pub name_draft: String,
    /// The name a preset rename replaced, put back if saving the new one fails.
    pub preset_name_before: Option<String>,
    /// A prompt or name edit that losing the device closed, when a reconnect's
    /// readback fails (`main.rs::mark_never_read()`): one still open then, or
    /// one the device closed earlier with no key since
    /// (`prompt_closed_by_device`). Keys still meant for it must not act on
    /// the Mute-only screen: Enter would toggle Mute, unmuting a muted mic,
    /// and a `q` in a name would quit. Enter, Space or
    /// Esc ends it, saying nothing was sent; other typing is ignored, saying
    /// so. Any other key, a click, a wheel step or a readback that works also
    /// ends it.
    pub input_cut_short: bool,
    /// A Factory Reset or preset load prompt closed by losing the device, not
    /// a key: at the loss, or by a mode change seen elsewhere whose re-read
    /// found the device gone (`main.rs::close_prompts()`). Keys aren't held back yet, as the screen
    /// still works (`q`, `r`). The next key clears it; until then, a
    /// reconnect whose readback fails holds keys back (`input_cut_short`).
    /// A readback that works clears it too.
    pub prompt_closed_by_device: bool,
    /// Mute shows OFF because nothing could read it, not because the device
    /// said so (`main.rs::mark_never_read()`, `keep_read_settings_unread()`,
    /// a mute write whose readback failed). The live poll's first answer is
    /// then a readback, not a change made on the device. Cleared by any mute
    /// read or a mute write that lands.
    pub mute_unconfirmed: bool,
    /// Set to `true` after the user first presses Enter on the factory reset button.
    /// A second Enter fires the action; any other key cancels.
    pub confirming_factory_reset: bool,
    /// The preset slot whose load box is open, showing what loading it would
    /// change. Enter or its Load button loads; any other key or click cancels.
    pub confirming_preset_load: Option<usize>,
    /// The preset slot and action a first click selected; only a second click on
    /// that same button fires it. Cleared by any other click or any key.
    pub armed_preset_action: Option<(usize, KeyCode)>,
    /// UI-only: how many Enter presses a click on an option of a segmented
    /// strip or option card stands for (`mouse::Target::Pill`), so
    /// `toggle_focused()` lands on the option clicked. `None` is one press, as
    /// from a key.
    pub pill_presses: Option<usize>,
    /// Rolling peak windows shared with the cpal capture thread.
    /// `short` (0.3 s) drives the bar; `long` (3.0 s) drives the peak-hold readout.
    pub peak_window: Arc<Mutex<PeakWindow>>,
    /// The time the meter is read at; `None` reads the system clock. The `--qa`
    /// harness sets its fake clock here, so peak-hold expiry follows `tick`.
    pub meter_clock: Option<Instant>,
    /// The newest firmware Shure lists for each model, once the background
    /// lookup answers. `None` before then, in demo mode, and if it failed.
    pub latest_firmware: Option<LatestFirmware>,
    /// The gain check, while it listens and then its result until closed.
    pub gain_check: Option<GainCheck>,
    /// True when the meter's capture stream couldn't start, so a gain check
    /// would hear nothing.
    pub meter_unavailable: bool,
    /// The input the meter listens to, while it runs.
    pub meter_input: Option<MeterInput>,
    /// Set when the device handle is replaced (a reconnect), or by `r` while
    /// the meter isn't on the device's own input, so the event loop starts the
    /// meter on the device's input again.
    pub meter_restart_pending: bool,
    /// The last reopen of the device failed and the status says so ("Can't
    /// open …"). The presence poll then treats it as seen plugged in, so an
    /// unplug right after an `r` that lost it still says it was unplugged.
    pub reopen_failing: bool,
}

impl Default for App {
    fn default() -> Self {
        Self {
            device_state: DeviceState::default(),
            active_tab: Tab::Main,
            focus: Focus::Mode,
            status_message: String::from("Press ? for help"),
            status_is_error: false,
            eq_selected_band: 0,
            should_quit: false,
            demo_mode: false,
            device_connected: true,
            state_unread: false,
            settings_never_read: false,
            never_read_answered: false,
            never_read_firmware: None,
            waiting_for_device: false,
            unread_gets: Vec::new(),
            help_visible: false,
            firmware_notice_visible: false,
            device_model: DeviceModel::Mvx2u,
            presets: [None, None, None, None],
            preset_unreadable: [false; PRESET_COUNT],
            input_cut_short: false,
            prompt_closed_by_device: false,
            mute_unconfirmed: false,
            preset_name_before: None,
            editing_preset_name: false,
            editing_preset_index: 0,
            editing_device_name: false,
            name_draft: String::new(),
            confirming_factory_reset: false,
            confirming_preset_load: None,
            armed_preset_action: None,
            pill_presses: None,
            peak_window: Arc::new(Mutex::new(PeakWindow::new())),
            meter_clock: None,
            latest_firmware: None,
            gain_check: None,
            meter_unavailable: false,
            meter_input: None,
            meter_restart_pending: false,
            reopen_failing: false,
        }
    }
}

impl App {
    fn set_status(&mut self, msg: impl Into<String>, is_error: bool) {
        self.status_message = msg.into();
        self.status_is_error = is_error;
    }

    /// Show `msg` without hiding an error the status bar already shows: after
    /// that error, which stays red, or in place of anything else.
    pub fn add_status(&mut self, msg: &str, is_error: bool) {
        if self.status_is_error {
            self.status_message.push(' ');
            self.status_message.push_str(msg);
        } else {
            self.set_status(msg, is_error);
        }
    }

    pub fn set_ok(&mut self, msg: impl Into<String>) {
        self.set_status(msg, false);
    }

    pub fn set_err(&mut self, msg: impl Into<String>) {
        self.set_status(msg, true);
    }

    /// Refuse a Mute Button change while its state is unread, and say why:
    /// first a device that hasn't been read at all, as for any other write.
    pub fn report_unavailable_mute_button(&mut self) {
        if self.state_unread {
            self.set_err(STATE_UNREAD_HINT);
            return;
        }
        match self
            .device_state
            .mute_button_needs_firmware(self.device_model)
        {
            Some(firmware) => self.set_err(format!("Mute Button needs firmware {firmware}+")),
            None => self.set_err(unavailable("Mute Button")),
        }
    }

    /// Whether the last readback went without the Playback Level, an optional
    /// read on the MV6 only (#99): its field then holds a default.
    pub fn playback_unread(&self) -> bool {
        self.unread_gets
            .iter()
            .any(|get| crate::protocol::is_playback_get(get))
    }

    /// Refuse a Playback Level change while its state is unread, and say why.
    pub fn report_unavailable_playback(&mut self) {
        if self.state_unread {
            self.set_err(STATE_UNREAD_HINT);
            return;
        }
        self.set_err(unavailable("Playback Level"));
    }

    /// Refuse a Gain change while Gain Lock is on, and say why: first a
    /// disconnected or unread device, as for any other write.
    pub fn report_gain_locked(&mut self) {
        if self.shown_disconnected() {
            self.set_err(self.disconnected_refusal());
        } else if self.state_unread {
            self.set_err(STATE_UNREAD_HINT);
        } else {
            self.set_err("Gain is locked — turn Gain Lock off first.");
        }
    }

    /// Refuse a Limiter change while its state is unread (only the MV7's
    /// optional read leaves it so), and say why, as for the Mute Button.
    pub fn report_unavailable_limiter(&mut self) {
        if self.state_unread {
            self.set_err(STATE_UNREAD_HINT);
            return;
        }
        self.set_err(unavailable("Limiter"));
    }

    // ── Tab navigation ────────────────────────────────────────────────────────

    /// Returns true when a tab does not exist on this model at all (Reverb
    /// everywhere but the MV7+, LED on models without LED settings). Hidden tabs
    /// are left out of the tab bar entirely.
    pub fn is_tab_hidden(&self, tab: Tab) -> bool {
        match tab {
            Tab::Reverb => match self.device_model {
                DeviceModel::Mv7Plus => false,
                DeviceModel::Mvx2u
                | DeviceModel::Mvx2uGen2
                | DeviceModel::Mv6
                | DeviceModel::Mv6Gen2
                | DeviceModel::Mv7 => true,
            },
            Tab::Led => match self.device_model {
                DeviceModel::Mv7 | DeviceModel::Mv7Plus => false,
                DeviceModel::Mvx2u
                | DeviceModel::Mvx2uGen2
                | DeviceModel::Mv6
                | DeviceModel::Mv6Gen2 => true,
            },
            Tab::Main | Tab::Eq | Tab::Dynamics | Tab::Presets | Tab::Info => false,
        }
    }

    /// Whether a preset or device name is being typed.
    pub fn editing_name(&self) -> bool {
        self.editing_preset_name || self.editing_device_name
    }

    /// Returns true when the Info tab offers Factory Reset: the models whose
    /// reset packet was captured from MOTIV (`cmd_factory_reset`). The original
    /// MV7 has no factory reset (MOTIV doesn't offer one); the MVX2U Gen 1 and
    /// MV6 are uncaptured. The UI hides the button and the Enter handler ignores
    /// it on every other model.
    pub fn supports_factory_reset(&self) -> bool {
        match self.device_model {
            DeviceModel::Mv7Plus | DeviceModel::Mv6Gen2 | DeviceModel::Mvx2uGen2 => true,
            DeviceModel::Mvx2u | DeviceModel::Mv6 | DeviceModel::Mv7 => false,
        }
    }

    /// The newest firmware, as Shure's archive writes it, when it is newer than
    /// what the device runs. `None` before the lookup answers, if it failed, in
    /// demo mode, on a model the archive isn't compared for, and while the
    /// installed version is unknown. Also while the device is disconnected or
    /// its settings were never read on this connection: the version shown is
    /// from before an unplug, and the device may be being updated meanwhile,
    /// as the notice says to do.
    pub fn firmware_update(&self) -> Option<&str> {
        if self.settings_never_read || !self.device_connected {
            return None;
        }
        match self
            .latest_firmware
            .as_ref()?
            .status(self.device_model, &self.device_state.firmware_version)?
        {
            FirmwareStatus::UpdateAvailable(newest) => Some(newest),
            FirmwareStatus::UpToDate => None,
        }
    }

    /// Once no update shows (a readback found it installed, or the device was
    /// lost), the notice closes and focus leaves the Firmware row, which is
    /// no longer a stop, for the first Info control left.
    pub fn settle_firmware(&mut self) {
        if self.firmware_update().is_none() {
            self.firmware_notice_visible = false;
        }
        if self.active_tab == Tab::Info
            && let Some(&first) = self.info_controls().first()
            && !self.info_controls().contains(&self.focus)
        {
            self.focus = first;
        }
    }

    /// Whether the firmware notice shows, and takes the keys.
    pub fn firmware_notice_open(&self) -> bool {
        self.firmware_notice_visible && self.firmware_update().is_some()
    }

    /// The Info tab's controls, in the order they are drawn.
    fn info_controls(&self) -> Vec<Focus> {
        [
            (self.device_model.has_device_rename(), Focus::DeviceName),
            (self.firmware_update().is_some(), Focus::Firmware),
            (self.supports_factory_reset(), Focus::FactoryReset),
        ]
        .into_iter()
        .filter_map(|(shown, focus)| shown.then_some(focus))
        .collect()
    }

    /// The Info control after (`forward`) or before the focused one, wrapping.
    /// Focus that isn't on one of them moves to the first.
    fn info_step(&self, forward: bool) -> Focus {
        let controls = self.info_controls();
        let Some(&first) = controls.first() else {
            return self.focus;
        };
        let Some(at) = controls.iter().position(|&focus| focus == self.focus) else {
            return first;
        };
        let count = controls.len();
        let next = if forward { at + 1 } else { at + count - 1 };
        controls[next % count]
    }

    /// Returns true when the EQ tab shows the 5 parametric bands. MVX2U Gen 1
    /// and Gen 2 show them in Manual mode (Gen 2 Auto shows the tone slider, Gen 1
    /// Auto locks the tab); the MV6 Gen 2 in its Advanced tone mode. The MV6 and
    /// MV7+ have only a tone slider and the MV7 a four-way preset.
    pub fn eq_bands_shown(&self) -> bool {
        match self.device_model {
            DeviceModel::Mvx2u | DeviceModel::Mvx2uGen2 => {
                self.device_state.mode == InputMode::Manual
            }
            DeviceModel::Mv6Gen2 => self.device_state.tone_advanced,
            DeviceModel::Mv6 | DeviceModel::Mv7 | DeviceModel::Mv7Plus => false,
        }
    }

    /// Returns true when `f` flattens the EQ: on the EQ tab, with the 5 bands on
    /// screen.
    pub fn can_flatten_eq(&self) -> bool {
        self.active_tab == Tab::Eq && self.eq_bands_shown()
    }

    /// The running gain check, if one is listening.
    pub fn gain_check_listening(&self) -> Option<&Listening> {
        match &self.gain_check {
            Some(GainCheck::Listening(listening)) => Some(listening),
            Some(GainCheck::Done(_)) | None => None,
        }
    }

    /// The Level meter's Enter, a second click on it, or `g` on the Main tab:
    /// cancel the running gain check, or start one where it can suggest a
    /// gain, saying why not elsewhere. Starting one replaces a shown result.
    pub fn toggle_gain_check(&mut self) {
        if self.gain_check_listening().is_some() {
            self.gain_check = None;
            self.set_ok("Gain check cancelled.");
        } else if self.demo_mode {
            self.set_err("Gain check needs a device: demo mode has no level meter.");
        } else if !self.device_connected {
            self.set_err("Gain check needs the device connected.");
        } else if self.state_unread {
            // Before the mode: unread, the mode shown may be a default.
            self.set_err(if self.is_waiting_for_device() {
                WAITING_FOR_DEVICE
            } else {
                STATE_UNREAD_HINT
            });
        } else if self.device_state.mode != InputMode::Manual {
            self.set_err(GAIN_CHECK_AUTO);
        } else if self.meter_unavailable {
            self.set_err("Gain check needs the level meter, which couldn't start.");
        } else if self.device_state.muted {
            self.set_err("Gain check needs the mic unmuted.");
        } else {
            // `None` only before the meter's first start: no warning then.
            let own_input = !matches!(self.meter_input, Some(MeterInput::Default));
            self.gain_check = Some(GainCheck::Listening(Listening::new(
                self.device_state.gain_tenths,
                own_input,
            )));
        }
    }

    /// Esc on the Main tab: cancel the running gain check, or close its result.
    pub fn close_gain_check(&mut self) {
        if let Some(GainCheck::Listening(_)) = self.gain_check.take() {
            self.set_ok("Gain check cancelled.");
        }
    }

    /// Feed the running gain check the meter's peak at `now`, and keep its
    /// result once it is done. A check stops, saying so after any error that
    /// explains it, when its result could no longer apply: the device gone or
    /// unread, out of Manual mode, or the mic muted. All but a mute also close
    /// a result, whose "Now" gain would no longer be known or apply. A gain
    /// change while it listens starts it over, since the loudest peak would
    /// otherwise mix two gains.
    pub fn sample_gain_check(&mut self, now: Instant) {
        let Some(check) = &self.gain_check else {
            return;
        };
        let listening = matches!(check, GainCheck::Listening(_));
        let stop = if !self.device_connected || self.state_unread {
            Some("Gain check stopped.")
        } else if self.device_state.mode != InputMode::Manual {
            Some("Gain check stopped: the device left Manual mode.")
        } else if listening && self.device_state.muted {
            Some("Gain check stopped: the mic is muted.")
        } else {
            None
        };
        if let Some(stop) = stop {
            self.gain_check = None;
            if listening {
                self.add_status(stop, false);
            }
            return;
        }
        if let Some(GainCheck::Listening(listening)) = &self.gain_check
            && listening.gain_tenths != self.device_state.gain_tenths
        {
            self.gain_check = Some(GainCheck::Listening(Listening::new(
                self.device_state.gain_tenths,
                listening.own_input,
            )));
        }
        let model = self.device_model;
        if let Some(GainCheck::Listening(listening)) = &mut self.gain_check {
            let peak_window = &self.peak_window;
            if let Some(outcome) = listening.sample(
                now,
                |since| {
                    peak_window
                        .try_lock()
                        .ok()
                        .and_then(|window| window.short.max_since(now, since))
                },
                model,
            ) {
                self.gain_check = Some(GainCheck::Done(outcome));
            }
        }
    }

    /// Returns true when Gain Lock is on and the model has one. A lock flag from
    /// a preset saved on another model is ignored, since there is no control
    /// here to turn it off.
    pub fn gain_locked(&self) -> bool {
        self.device_model.has_gain_lock() && self.device_state.mv6_gain_locked
    }

    /// Keep the view valid after the device state changed underneath it, such as
    /// a refresh that finds the mode, tone mode or LED theme changed. Leave a
    /// tab that is now locked, and re-pick focus whenever the focused control is
    /// no longer in the active tab's focus ring. Without this, ←/→ would still
    /// adjust controls no longer on screen. Controls that are still shown keep
    /// focus, so a mode switched elsewhere leaves Mute focused and loading a
    /// preset leaves you on its slot.
    pub fn settle_focus(&mut self) {
        self.settle_firmware();
        if self.is_tab_locked(self.active_tab) {
            self.active_tab = Tab::Main;
            self.reset_focus_for_tab();
        } else {
            // A control the tab still shows keeps focus, so after a mode
            // switched elsewhere, Enter meant for Mute doesn't toggle Mode.
            let kept = self.focus;
            self.reset_focus_for_tab();
            if self.focus_ring().contains(&kept) {
                self.focus = kept;
            }
        }
    }

    /// Every focus `focus_next()` reaches from the current one, in order. Focus
    /// is put back afterwards, and so is the selected EQ band, which
    /// `focus_next()` only reads today but `settle_focus()` must never move.
    pub fn focus_ring(&mut self) -> Vec<Focus> {
        let (first, band) = (self.focus, self.eq_selected_band);
        let mut ring = Vec::new();
        while !ring.contains(&self.focus) {
            ring.push(self.focus);
            self.focus_next();
        }
        (self.focus, self.eq_selected_band) = (first, band);
        ring
    }

    /// Returns true when a tab should be inaccessible given the current device state.
    ///
    /// MVX2U Gen 1 and MV7: EQ and Dynamics are locked in Auto Level mode — the
    /// device manages those parameters itself (the MV7 resets them on entering Auto).
    /// MVX2U Gen 2 and the MV6s: EQ and Dynamics are always accessible regardless of mode.
    /// Hidden tabs count as locked so tab cycling skips them.
    pub fn is_tab_locked(&self, tab: Tab) -> bool {
        let locked_in_auto = match self.device_model {
            DeviceModel::Mvx2u | DeviceModel::Mv7 => true,
            DeviceModel::Mvx2uGen2
            | DeviceModel::Mv6
            | DeviceModel::Mv6Gen2
            | DeviceModel::Mv7Plus => false,
        };
        let auto_managed = match tab {
            Tab::Eq | Tab::Dynamics => true,
            Tab::Main | Tab::Reverb | Tab::Led | Tab::Presets | Tab::Info => false,
        };
        // Never read, only Main has anything true to show (its Mute).
        let needs_settings = match tab {
            Tab::Main => false,
            Tab::Eq | Tab::Dynamics | Tab::Reverb | Tab::Led | Tab::Presets | Tab::Info => true,
        };
        self.is_tab_hidden(tab)
            || (auto_managed && locked_in_auto && self.device_state.mode == InputMode::Auto)
            || (needs_settings && self.settings_never_read)
    }

    /// Whether the screen waits for another shurectl (`waiting_for_device`).
    /// Not once the device is unplugged: that, not the other shurectl, is
    /// then why nothing is read, and a replug reads it or waits again.
    pub fn is_waiting_for_device(&self) -> bool {
        self.waiting_for_device && self.device_connected
    }

    /// Shown disconnected, outside demo mode: writes other than mute are
    /// refused before anything is sent (`main.rs::refused_while_disconnected()`).
    pub fn shown_disconnected(&self) -> bool {
        !self.device_connected && !self.demo_mode
    }

    /// The status for a write refused while the device is shown disconnected.
    /// No reconnect hint: the status that marked it lost gave the right one.
    pub fn disconnected_refusal(&self) -> String {
        format!(
            "Nothing sent: {} is disconnected.",
            self.device_model.display_name()
        )
    }

    /// Nothing could be sent, so no control shows, not even Mute: another
    /// shurectl holds the device, or the settings were never read on a device
    /// that isn't connected (one plugged back in that can't be opened, or an
    /// `r` that lost it). The never-read screen offers Mute only to a device
    /// that can take it, since a mute press that fails leaves the mic live.
    pub fn shows_no_controls(&self) -> bool {
        self.is_waiting_for_device() || (self.settings_never_read && !self.device_connected)
    }

    /// Select a visible, available tab (shared by keyboard and mouse navigation).
    pub fn select_tab(&mut self, tab: Tab) {
        // Re-selecting the active tab (a click on its label) keeps focus.
        if tab != self.active_tab && !self.is_tab_locked(tab) {
            self.active_tab = tab;
            self.reset_focus_for_tab();
        }
    }

    pub fn next_tab(&mut self) {
        // Skip past any locked tabs so we never land on one.
        let mut candidate = self.active_tab.next();
        for _ in 0..Tab::ALL.len() {
            if !self.is_tab_locked(candidate) {
                break;
            }
            candidate = candidate.next();
        }
        self.select_tab(candidate);
    }

    pub fn prev_tab(&mut self) {
        // Skip past any locked tabs so we never land on one.
        let mut candidate = self.active_tab.prev();
        for _ in 0..Tab::ALL.len() {
            if !self.is_tab_locked(candidate) {
                break;
            }
            candidate = candidate.prev();
        }
        self.select_tab(candidate);
    }

    fn reset_focus_for_tab(&mut self) {
        if self.settings_never_read {
            self.focus = Focus::Mute;
            return;
        }
        self.focus = match (self.active_tab, self.device_model) {
            (Tab::Main, DeviceModel::Mv6 | DeviceModel::Mv6Gen2) => match self.device_state.mode {
                InputMode::Manual => Focus::Gain,
                InputMode::Auto => Focus::Mode,
            },
            (Tab::Main, DeviceModel::Mv7Plus) => match self.device_state.mode {
                InputMode::Manual => Focus::Gain,
                InputMode::Auto => Focus::Mode,
            },
            (Tab::Main, DeviceModel::Mv7) => match self.device_state.mode {
                InputMode::Manual => Focus::Gain,
                InputMode::Auto => Focus::Mode,
            },
            (Tab::Main, DeviceModel::Mvx2u) => match self.device_state.mode {
                InputMode::Manual => Focus::Gain,
                InputMode::Auto => Focus::Mode,
            },
            (Tab::Main, DeviceModel::Mvx2uGen2) => match self.device_state.mode {
                InputMode::Manual => Focus::Gain,
                InputMode::Auto => Focus::Mode,
            },
            (Tab::Eq, DeviceModel::Mv6 | DeviceModel::Mv7Plus) => Focus::Tone,
            (Tab::Eq, DeviceModel::Mv6Gen2) => Focus::ToneMode,
            (Tab::Eq, DeviceModel::Mvx2u) => Focus::EqEnable,
            (Tab::Eq, DeviceModel::Mv7) => Focus::EqPreset,
            (Tab::Eq, DeviceModel::Mvx2uGen2) => match self.device_state.mode {
                InputMode::Auto => Focus::Tone,
                InputMode::Manual => Focus::EqBandSelect,
            },
            (Tab::Dynamics, DeviceModel::Mv6 | DeviceModel::Mv6Gen2) => Focus::Denoiser,
            (Tab::Dynamics, DeviceModel::Mv7Plus | DeviceModel::Mv7) => Focus::Limiter,
            (Tab::Dynamics, DeviceModel::Mvx2u) => Focus::Limiter,
            (Tab::Dynamics, DeviceModel::Mvx2uGen2) => match self.device_state.mode {
                InputMode::Auto => Focus::Denoiser,
                InputMode::Manual => Focus::Limiter,
            },
            (Tab::Reverb, _) => Focus::ReverbOutput,
            (Tab::Led, DeviceModel::Mv7) => Focus::LedLiveMeter,
            // The models without LED settings never show the tab (`is_tab_hidden()`).
            (
                Tab::Led,
                DeviceModel::Mv7Plus
                | DeviceModel::Mvx2u
                | DeviceModel::Mvx2uGen2
                | DeviceModel::Mv6
                | DeviceModel::Mv6Gen2,
            ) => Focus::LedBehavior,
            (Tab::Presets, _) => Focus::PresetName(0),
            // Models with no Info control keep the old, inert Factory Reset focus.
            (Tab::Info, _) => self
                .info_controls()
                .first()
                .copied()
                .unwrap_or(Focus::FactoryReset),
        };
    }

    // ── Focus cycling within a tab ────────────────────────────────────────────
    //
    // GainCheck is the Level meter, which sits after Gain (and Gain Lock) on
    // every model and starts a gain check.
    //
    // MVX2U Gen 1 Main cycles:
    //   Manual: Mode → Mute → Gain → GainCheck → MonitorMix → Phantom → Lock → (wrap)
    //   Auto:   Mode → Mute → AutoPosition → AutoTone → AutoGain → MonitorMix → Phantom → Lock → (wrap)
    //
    // MVX2U Gen 2 Main cycles:
    //   Manual: Mode → Mute → Gain → GainLock → GainCheck → MonitorMix → PlaybackMix → Phantom
    //           → (wrap)
    //   Auto:   Mode → Mute → MonitorMix → PlaybackMix → Phantom → (wrap)
    //
    // MVX2U Gen 2 EQ cycles:
    //   Auto:   Tone (slider only)
    //   Manual: EqBandSelect → EqGain(band) → (wrap)
    //
    // MVX2U Gen 2 Dynamics cycles:
    //   Manual: Limiter → Compressor → Denoiser → PopperStopper → Hpf → (wrap)
    //   Auto:   Denoiser → PopperStopper → Hpf → (wrap)
    //   (A mode change while on Limiter/Compressor is fixed up by settle_focus().)
    //
    // MV6 Main cycles (Playback Level unconfirmed on hardware, see has_playback_mix):
    //   Manual: Mode → Mute → Gain → GainLock → GainCheck → MonitorMix → PlaybackMix → (wrap)
    //   Auto:   Mode → Mute → MonitorMix → PlaybackMix → (wrap)
    //
    // MV6 EQ:      Tone (slider only, no bands)
    // MV6 Dynamics: Denoiser → PopperStopper → MuteBtnDisable → Hpf → (wrap)
    //
    // MV6 Gen 2: as MV6, plus Mic Preset last (a device extra), and in Auto its
    // Auto Level controls (Gen 1 order):
    //   Manual: Mode → Mute → Gain → GainLock → GainCheck → MonitorMix → PlaybackMix
    //           → MicPreset → (wrap)
    //   Auto:   Mode → Mute → AutoGain (Target Level) → AdaptationRate → MonitorMix
    //           → PlaybackMix → MicPreset → (wrap)
    //   EQ:     ToneMode → Tone (Simple) or EqBandSelect → EqGain(band) (Advanced)
    //
    // MV7 Main cycles (Gen 1 order, minus Auto Gain and Phantom which it lacks):
    //   Manual: Mode → Mute → Gain → GainCheck → MonitorMix → Lock → (wrap)
    //   Auto:   Mode → Mute → AutoPosition → AutoTone → MonitorMix → Lock → (wrap)
    // MV7 EQ: EqPreset. MV7 Dynamics: Compressor. MV7 LED: LedLiveMeter → LedNightMode.
    //
    // MV7+ Main cycles:
    //   Manual: Mode → Mute → Gain → GainCheck → MonitorMix → PlaybackMix → (wrap)
    //   Auto:   Mode → Mute → MonitorMix → PlaybackMix → (wrap)
    // MV7+ EQ: Tone. MV7+ Dynamics: Limiter → Compressor → Denoiser → PopperStopper
    //   → MuteBtnDisable → Hpf → (wrap). Reverb and LED tabs: MV7+ only.
    pub fn focus_next(&mut self) {
        // Mute is the only control shown until the settings are read.
        if self.settings_never_read {
            self.focus = Focus::Mute;
            return;
        }
        self.focus = match (
            &self.active_tab,
            &self.focus,
            &self.device_model,
            &self.device_state.mode,
        ) {
            // ── MV6 Gen 2 tail: Mic Level → Playback Level → Mic Preset ───────
            (Tab::Main, Focus::MonitorMix, DeviceModel::Mv6Gen2, _) => Focus::PlaybackMix,
            (Tab::Main, Focus::PlaybackMix, DeviceModel::Mv6Gen2, _) => Focus::MicPreset,
            (Tab::Main, Focus::MicPreset, DeviceModel::Mv6Gen2, _) => Focus::Mode,
            // ── MV6 Gen 2 Auto Level controls ─────────────────────────────────
            (Tab::Main, Focus::Mute, DeviceModel::Mv6Gen2, InputMode::Auto) => Focus::AutoGain,
            (Tab::Main, Focus::AutoGain, DeviceModel::Mv6Gen2, InputMode::Auto) => {
                Focus::AdaptationRate
            }
            (Tab::Main, Focus::AdaptationRate, DeviceModel::Mv6Gen2, InputMode::Auto) => {
                Focus::MonitorMix
            }
            // ── MV6 Main cycle ────────────────────────────────────────────────
            (
                Tab::Main,
                Focus::Mode,
                DeviceModel::Mv6 | DeviceModel::Mv6Gen2,
                InputMode::Manual,
            ) => Focus::Mute,
            (
                Tab::Main,
                Focus::Mute,
                DeviceModel::Mv6 | DeviceModel::Mv6Gen2,
                InputMode::Manual,
            ) => Focus::Gain,
            (
                Tab::Main,
                Focus::Gain,
                DeviceModel::Mv6 | DeviceModel::Mv6Gen2,
                InputMode::Manual,
            ) => Focus::GainLock,
            (
                Tab::Main,
                Focus::GainLock,
                DeviceModel::Mv6 | DeviceModel::Mv6Gen2,
                InputMode::Manual,
            ) => Focus::GainCheck,
            (
                Tab::Main,
                Focus::GainCheck,
                DeviceModel::Mv6 | DeviceModel::Mv6Gen2,
                InputMode::Manual,
            ) => Focus::MonitorMix,
            (Tab::Main, Focus::MonitorMix, DeviceModel::Mv6, InputMode::Manual) => {
                Focus::PlaybackMix
            }
            (Tab::Main, Focus::Mode, DeviceModel::Mv6 | DeviceModel::Mv6Gen2, InputMode::Auto) => {
                Focus::Mute
            }
            (Tab::Main, Focus::Mute, DeviceModel::Mv6, InputMode::Auto) => Focus::MonitorMix,
            (Tab::Main, Focus::MonitorMix, DeviceModel::Mv6, InputMode::Auto) => Focus::PlaybackMix,
            (Tab::Main, Focus::PlaybackMix, DeviceModel::Mv6, _) => Focus::Mode,
            (Tab::Main, _, DeviceModel::Mv6 | DeviceModel::Mv6Gen2, _) => Focus::Mode,

            // ── MVX2U Manual cycle ────────────────────────────────────────────
            (Tab::Main, Focus::Mode, DeviceModel::Mvx2u, InputMode::Manual) => Focus::Mute,
            (Tab::Main, Focus::Mute, DeviceModel::Mvx2u, InputMode::Manual) => Focus::Gain,
            (Tab::Main, Focus::Gain, DeviceModel::Mvx2u, InputMode::Manual) => Focus::GainCheck,
            (Tab::Main, Focus::GainCheck, DeviceModel::Mvx2u, InputMode::Manual) => {
                Focus::MonitorMix
            }
            // ── MVX2U Auto cycle ──────────────────────────────────────────────
            (Tab::Main, Focus::Mode, DeviceModel::Mvx2u, InputMode::Auto) => Focus::Mute,
            (Tab::Main, Focus::Mute, DeviceModel::Mvx2u, InputMode::Auto) => Focus::AutoPosition,
            (Tab::Main, Focus::AutoPosition, DeviceModel::Mvx2u, InputMode::Auto) => {
                Focus::AutoTone
            }
            (Tab::Main, Focus::AutoTone, DeviceModel::Mvx2u, InputMode::Auto) => Focus::AutoGain,
            (Tab::Main, Focus::AutoGain, DeviceModel::Mvx2u, InputMode::Auto) => Focus::MonitorMix,
            // ── MVX2U shared tail ─────────────────────────────────────────────
            (Tab::Main, Focus::MonitorMix, DeviceModel::Mvx2u, _) => Focus::Phantom,
            (Tab::Main, Focus::Phantom, DeviceModel::Mvx2u, _) => Focus::Lock,
            (Tab::Main, Focus::Lock, DeviceModel::Mvx2u, _) => Focus::Mode,
            (Tab::Main, _, DeviceModel::Mvx2u, _) => Focus::Mode,

            // ── MV6 / MV7+ EQ (Tone only) ────────────────────────────────────
            (Tab::Eq, _, DeviceModel::Mv6 | DeviceModel::Mv7Plus, _) => Focus::Tone, // Tone is the only EQ control

            // ── MV6 Gen 2 EQ: ToneMode → Tone (Simple) or bands (Advanced) ───
            (Tab::Eq, Focus::ToneMode, DeviceModel::Mv6Gen2, _)
                if self.device_state.tone_advanced =>
            {
                Focus::EqBandSelect
            }
            (Tab::Eq, Focus::ToneMode, DeviceModel::Mv6Gen2, _) => Focus::Tone,
            (Tab::Eq, Focus::EqBandSelect, DeviceModel::Mv6Gen2, _) => {
                Focus::EqGain(self.eq_selected_band)
            }
            (Tab::Eq, _, DeviceModel::Mv6Gen2, _) => Focus::ToneMode,

            // ── MVX2U Gen 2 Main cycle ────────────────────────────────────────
            (Tab::Main, Focus::Mode, DeviceModel::Mvx2uGen2, InputMode::Manual) => Focus::Mute,
            (Tab::Main, Focus::Mute, DeviceModel::Mvx2uGen2, InputMode::Manual) => Focus::Gain,
            (Tab::Main, Focus::Gain, DeviceModel::Mvx2uGen2, InputMode::Manual) => Focus::GainLock,
            (Tab::Main, Focus::GainLock, DeviceModel::Mvx2uGen2, InputMode::Manual) => {
                Focus::GainCheck
            }
            (Tab::Main, Focus::GainCheck, DeviceModel::Mvx2uGen2, InputMode::Manual) => {
                Focus::MonitorMix
            }
            (Tab::Main, Focus::Mode, DeviceModel::Mvx2uGen2, InputMode::Auto) => Focus::Mute,
            (Tab::Main, Focus::Mute, DeviceModel::Mvx2uGen2, InputMode::Auto) => Focus::MonitorMix,
            (Tab::Main, Focus::MonitorMix, DeviceModel::Mvx2uGen2, _) => Focus::PlaybackMix,
            (Tab::Main, Focus::PlaybackMix, DeviceModel::Mvx2uGen2, _) => Focus::Phantom,
            (Tab::Main, Focus::Phantom, DeviceModel::Mvx2uGen2, _) => Focus::Mode,
            (Tab::Main, _, DeviceModel::Mvx2uGen2, _) => Focus::Mode,

            // ── MVX2U Gen 2 EQ (Tone in Auto, 5-band in Manual) ──────────────
            (Tab::Eq, _, DeviceModel::Mvx2uGen2, InputMode::Auto) => Focus::Tone,
            (Tab::Eq, Focus::EqBandSelect, DeviceModel::Mvx2uGen2, InputMode::Manual) => {
                Focus::EqGain(self.eq_selected_band)
            }
            (Tab::Eq, Focus::EqGain(_), DeviceModel::Mvx2uGen2, InputMode::Manual) => {
                Focus::EqBandSelect
            }
            (Tab::Eq, _, DeviceModel::Mvx2uGen2, _) => Focus::EqBandSelect,

            // ── MVX2U Gen 2 Dynamics ──────────────────────────────────────────
            (Tab::Dynamics, Focus::Limiter, DeviceModel::Mvx2uGen2, _) => Focus::Compressor,
            (Tab::Dynamics, Focus::Compressor, DeviceModel::Mvx2uGen2, _) => Focus::Denoiser,
            (Tab::Dynamics, Focus::Denoiser, DeviceModel::Mvx2uGen2, InputMode::Manual) => {
                Focus::PopperStopper
            }
            (Tab::Dynamics, Focus::PopperStopper, DeviceModel::Mvx2uGen2, InputMode::Manual) => {
                Focus::Hpf
            }
            (Tab::Dynamics, Focus::Hpf, DeviceModel::Mvx2uGen2, InputMode::Manual) => {
                Focus::Limiter
            }
            (Tab::Dynamics, Focus::Denoiser, DeviceModel::Mvx2uGen2, InputMode::Auto) => {
                Focus::PopperStopper
            }
            (Tab::Dynamics, Focus::PopperStopper, DeviceModel::Mvx2uGen2, InputMode::Auto) => {
                Focus::Hpf
            }
            (Tab::Dynamics, Focus::Hpf, DeviceModel::Mvx2uGen2, InputMode::Auto) => Focus::Denoiser,
            (Tab::Dynamics, _, DeviceModel::Mvx2uGen2, InputMode::Manual) => Focus::Limiter,
            (Tab::Dynamics, _, DeviceModel::Mvx2uGen2, _) => Focus::Denoiser,

            // ── MVX2U EQ ──────────────────────────────────────────────────────
            (Tab::Eq, Focus::EqEnable, DeviceModel::Mvx2u, _) => Focus::EqBandSelect,
            (Tab::Eq, Focus::EqBandSelect, DeviceModel::Mvx2u, _) => {
                Focus::EqBandEnable(self.eq_selected_band)
            }
            (Tab::Eq, Focus::EqBandEnable(b), DeviceModel::Mvx2u, _) => Focus::EqGain(*b),
            (Tab::Eq, Focus::EqGain(_), DeviceModel::Mvx2u, _) => Focus::EqEnable,
            (Tab::Eq, _, DeviceModel::Mvx2u, _) => Focus::EqEnable,

            // ── MV6 Dynamics ──────────────────────────────────────────────────
            (Tab::Dynamics, Focus::Denoiser, DeviceModel::Mv6 | DeviceModel::Mv6Gen2, _) => {
                Focus::PopperStopper
            }
            (Tab::Dynamics, Focus::PopperStopper, DeviceModel::Mv6 | DeviceModel::Mv6Gen2, _) => {
                Focus::MuteBtnDisable
            }
            (Tab::Dynamics, Focus::MuteBtnDisable, DeviceModel::Mv6 | DeviceModel::Mv6Gen2, _) => {
                Focus::Hpf
            }
            (Tab::Dynamics, Focus::Hpf, DeviceModel::Mv6 | DeviceModel::Mv6Gen2, _) => {
                Focus::Denoiser
            }
            (Tab::Dynamics, _, DeviceModel::Mv6 | DeviceModel::Mv6Gen2, _) => Focus::Denoiser,

            // ── MV7+ Main cycle
            (Tab::Main, Focus::Mode, DeviceModel::Mv7Plus, _) => Focus::Mute,
            (Tab::Main, Focus::Mute, DeviceModel::Mv7Plus, InputMode::Manual) => Focus::Gain,
            (Tab::Main, Focus::Gain, DeviceModel::Mv7Plus, InputMode::Manual) => Focus::GainCheck,
            (Tab::Main, Focus::GainCheck, DeviceModel::Mv7Plus, InputMode::Manual) => {
                Focus::MonitorMix
            }
            (Tab::Main, Focus::Mute, DeviceModel::Mv7Plus, InputMode::Auto) => Focus::MonitorMix,
            (Tab::Main, Focus::MonitorMix, DeviceModel::Mv7Plus, _) => Focus::PlaybackMix,
            (Tab::Main, Focus::PlaybackMix, DeviceModel::Mv7Plus, _) => Focus::Mode,
            (Tab::Main, _, DeviceModel::Mv7Plus, _) => Focus::Mode,

            // ── MV7+ Dynamics (Limiter+Comp+Denoiser+Popper+MuteBtn+Hpf)
            (Tab::Dynamics, Focus::Limiter, DeviceModel::Mv7Plus, _) => Focus::Compressor,
            (Tab::Dynamics, Focus::Compressor, DeviceModel::Mv7Plus, _) => Focus::Denoiser,
            (Tab::Dynamics, Focus::Denoiser, DeviceModel::Mv7Plus, _) => Focus::PopperStopper,
            (Tab::Dynamics, Focus::PopperStopper, DeviceModel::Mv7Plus, _) => Focus::MuteBtnDisable,
            (Tab::Dynamics, Focus::MuteBtnDisable, DeviceModel::Mv7Plus, _) => Focus::Hpf,
            (Tab::Dynamics, Focus::Hpf, DeviceModel::Mv7Plus, _) => Focus::Limiter,
            (Tab::Dynamics, _, DeviceModel::Mv7Plus, _) => Focus::Limiter,

            // ── MV7 Main cycle ────────────────────────────────────────────────
            (Tab::Main, Focus::Mode, DeviceModel::Mv7, _) => Focus::Mute,
            (Tab::Main, Focus::Mute, DeviceModel::Mv7, InputMode::Manual) => Focus::Gain,
            (Tab::Main, Focus::Gain, DeviceModel::Mv7, InputMode::Manual) => Focus::GainCheck,
            (Tab::Main, Focus::GainCheck, DeviceModel::Mv7, InputMode::Manual) => Focus::MonitorMix,
            (Tab::Main, Focus::Mute, DeviceModel::Mv7, InputMode::Auto) => Focus::AutoPosition,
            (Tab::Main, Focus::AutoPosition, DeviceModel::Mv7, InputMode::Auto) => Focus::AutoTone,
            (Tab::Main, Focus::AutoTone, DeviceModel::Mv7, InputMode::Auto) => Focus::MonitorMix,
            (Tab::Main, Focus::MonitorMix, DeviceModel::Mv7, _) => Focus::Lock,
            (Tab::Main, Focus::Lock, DeviceModel::Mv7, _) => Focus::Mode,
            (Tab::Main, _, DeviceModel::Mv7, _) => Focus::Mode,

            // ── MV7 EQ, Dynamics, LED ─────────────────────────────────────────
            (Tab::Eq, _, DeviceModel::Mv7, _) => Focus::EqPreset,
            (Tab::Dynamics, Focus::Limiter, DeviceModel::Mv7, _) => Focus::Compressor,
            (Tab::Dynamics, _, DeviceModel::Mv7, _) => Focus::Limiter,
            (Tab::Led, Focus::LedLiveMeter, DeviceModel::Mv7, _) => Focus::LedNightMode,
            (Tab::Led, _, DeviceModel::Mv7, _) => Focus::LedLiveMeter,

            // ── Reverb tab (MV7+ only)
            (Tab::Reverb, Focus::ReverbOutput, _, _) => Focus::ReverbMonitor,
            (Tab::Reverb, Focus::ReverbMonitor, _, _) => Focus::ReverbPreset,
            (Tab::Reverb, Focus::ReverbPreset, _, _) => Focus::ReverbIntensity,
            (Tab::Reverb, Focus::ReverbIntensity, _, _) => Focus::ReverbOutput,
            (Tab::Reverb, _, _, _) => Focus::ReverbOutput,

            // ── LED tab (MV7+ only)
            (Tab::Led, Focus::LedBehavior, _, _) => Focus::LedBrightness,
            (Tab::Led, Focus::LedBrightness, _, _) => Focus::LedTheme,
            (Tab::Led, Focus::LedTheme, _, _) => self.led_first_color_focus(),
            (Tab::Led, Focus::LedSolidR, _, _) => Focus::LedSolidG,
            (Tab::Led, Focus::LedSolidG, _, _) => Focus::LedSolidB,
            (Tab::Led, Focus::LedSolidB, _, _) => Focus::LedBehavior,
            (Tab::Led, Focus::LedPulsingR, _, _) => Focus::LedPulsingG,
            (Tab::Led, Focus::LedPulsingG, _, _) => Focus::LedPulsingB,
            (Tab::Led, Focus::LedPulsingB, _, _) => Focus::LedBehavior,
            (Tab::Led, Focus::LedLiveEdgeR, _, _) => Focus::LedLiveEdgeG,
            (Tab::Led, Focus::LedLiveEdgeG, _, _) => Focus::LedLiveEdgeB,
            (Tab::Led, Focus::LedLiveEdgeB, _, _) => Focus::LedLiveMiddleR,
            (Tab::Led, Focus::LedLiveMiddleR, _, _) => Focus::LedLiveMiddleG,
            (Tab::Led, Focus::LedLiveMiddleG, _, _) => Focus::LedLiveMiddleB,
            (Tab::Led, Focus::LedLiveMiddleB, _, _) => Focus::LedLiveInteriorR,
            (Tab::Led, Focus::LedLiveInteriorR, _, _) => Focus::LedLiveInteriorG,
            (Tab::Led, Focus::LedLiveInteriorG, _, _) => Focus::LedLiveInteriorB,
            (Tab::Led, Focus::LedLiveInteriorB, _, _) => Focus::LedBehavior,
            (Tab::Led, _, _, _) => Focus::LedBehavior,

            // ── MVX2U Dynamics ────────────────────────────────────────────────
            (Tab::Dynamics, Focus::Limiter, DeviceModel::Mvx2u, _) => Focus::Compressor,
            (Tab::Dynamics, Focus::Compressor, DeviceModel::Mvx2u, _) => Focus::Hpf,
            (Tab::Dynamics, Focus::Hpf, DeviceModel::Mvx2u, _) => Focus::Limiter,
            (Tab::Dynamics, _, DeviceModel::Mvx2u, _) => Focus::Limiter,

            (Tab::Presets, Focus::PresetName(i), _, _) => Focus::PresetActions(*i),
            (Tab::Presets, Focus::PresetActions(i), _, _) => {
                Focus::PresetName((i + 1) % PRESET_COUNT)
            }
            (Tab::Presets, _, _, _) => Focus::PresetName(0),

            (Tab::Info, _, _, _) => self.info_step(true),
        };
    }

    pub fn focus_prev(&mut self) {
        if self.settings_never_read {
            self.focus = Focus::Mute;
            return;
        }
        self.focus = match (
            &self.active_tab,
            &self.focus,
            &self.device_model,
            &self.device_state.mode,
        ) {
            // ── MV6 Gen 2 tail reverse ────────────────────────────────────────
            (Tab::Main, Focus::Mode, DeviceModel::Mv6Gen2, _) => Focus::MicPreset,
            (Tab::Main, Focus::MicPreset, DeviceModel::Mv6Gen2, _) => Focus::PlaybackMix,
            (Tab::Main, Focus::PlaybackMix, DeviceModel::Mv6Gen2, _) => Focus::MonitorMix,
            // ── MV6 Gen 2 Auto Level controls reverse ─────────────────────────
            (Tab::Main, Focus::MonitorMix, DeviceModel::Mv6Gen2, InputMode::Auto) => {
                Focus::AdaptationRate
            }
            (Tab::Main, Focus::AdaptationRate, DeviceModel::Mv6Gen2, InputMode::Auto) => {
                Focus::AutoGain
            }
            (Tab::Main, Focus::AutoGain, DeviceModel::Mv6Gen2, InputMode::Auto) => Focus::Mute,
            // ── MV6 Main reverse ──────────────────────────────────────────────
            (Tab::Main, Focus::Mode, DeviceModel::Mv6, InputMode::Manual) => Focus::PlaybackMix,
            (
                Tab::Main,
                Focus::Mute,
                DeviceModel::Mv6 | DeviceModel::Mv6Gen2,
                InputMode::Manual,
            ) => Focus::Mode,
            (
                Tab::Main,
                Focus::Gain,
                DeviceModel::Mv6 | DeviceModel::Mv6Gen2,
                InputMode::Manual,
            ) => Focus::Mute,
            (
                Tab::Main,
                Focus::GainLock,
                DeviceModel::Mv6 | DeviceModel::Mv6Gen2,
                InputMode::Manual,
            ) => Focus::Gain,
            (
                Tab::Main,
                Focus::MonitorMix,
                DeviceModel::Mv6 | DeviceModel::Mv6Gen2,
                InputMode::Manual,
            ) => Focus::GainCheck,
            (
                Tab::Main,
                Focus::GainCheck,
                DeviceModel::Mv6 | DeviceModel::Mv6Gen2,
                InputMode::Manual,
            ) => Focus::GainLock,
            (Tab::Main, Focus::Mode, DeviceModel::Mv6, InputMode::Auto) => Focus::PlaybackMix,
            (Tab::Main, Focus::PlaybackMix, DeviceModel::Mv6, _) => Focus::MonitorMix,
            (Tab::Main, Focus::Mute, DeviceModel::Mv6 | DeviceModel::Mv6Gen2, InputMode::Auto) => {
                Focus::Mode
            }
            (Tab::Main, Focus::MonitorMix, DeviceModel::Mv6, InputMode::Auto) => Focus::Mute,
            (Tab::Main, _, DeviceModel::Mv6 | DeviceModel::Mv6Gen2, _) => Focus::Mode,

            // ── MVX2U Manual reverse ──────────────────────────────────────────
            (Tab::Main, Focus::Mode, DeviceModel::Mvx2u, InputMode::Manual) => Focus::Lock,
            (Tab::Main, Focus::Mute, DeviceModel::Mvx2u, InputMode::Manual) => Focus::Mode,
            (Tab::Main, Focus::Gain, DeviceModel::Mvx2u, InputMode::Manual) => Focus::Mute,
            // ── MVX2U Auto reverse ────────────────────────────────────────────
            (Tab::Main, Focus::Mode, DeviceModel::Mvx2u, InputMode::Auto) => Focus::Lock,
            (Tab::Main, Focus::Mute, DeviceModel::Mvx2u, InputMode::Auto) => Focus::Mode,
            (Tab::Main, Focus::AutoPosition, DeviceModel::Mvx2u, InputMode::Auto) => Focus::Mute,
            (Tab::Main, Focus::AutoTone, DeviceModel::Mvx2u, InputMode::Auto) => {
                Focus::AutoPosition
            }
            (Tab::Main, Focus::AutoGain, DeviceModel::Mvx2u, InputMode::Auto) => Focus::AutoTone,
            // ── MVX2U shared tail reverse ─────────────────────────────────────
            (Tab::Main, Focus::MonitorMix, DeviceModel::Mvx2u, InputMode::Manual) => {
                Focus::GainCheck
            }
            (Tab::Main, Focus::GainCheck, DeviceModel::Mvx2u, InputMode::Manual) => Focus::Gain,
            (Tab::Main, Focus::MonitorMix, DeviceModel::Mvx2u, InputMode::Auto) => Focus::AutoGain,
            (Tab::Main, Focus::Phantom, DeviceModel::Mvx2u, _) => Focus::MonitorMix,
            (Tab::Main, Focus::Lock, DeviceModel::Mvx2u, _) => Focus::Phantom,
            (Tab::Main, _, DeviceModel::Mvx2u, _) => Focus::Mode,

            // ── MV6 / MV7+ EQ ────────────────────────────────────────────────
            (Tab::Eq, _, DeviceModel::Mv6 | DeviceModel::Mv7Plus, _) => Focus::Tone,

            // ── MV6 Gen 2 EQ reverse ──────────────────────────────────────────
            (Tab::Eq, Focus::ToneMode, DeviceModel::Mv6Gen2, _)
                if self.device_state.tone_advanced =>
            {
                Focus::EqGain(self.eq_selected_band)
            }
            (Tab::Eq, Focus::ToneMode, DeviceModel::Mv6Gen2, _) => Focus::Tone,
            (Tab::Eq, Focus::EqGain(_), DeviceModel::Mv6Gen2, _) => Focus::EqBandSelect,
            (Tab::Eq, _, DeviceModel::Mv6Gen2, _) => Focus::ToneMode,

            // ── MVX2U Gen 2 Main reverse ──────────────────────────────────────
            (Tab::Main, Focus::Mode, DeviceModel::Mvx2uGen2, InputMode::Manual) => Focus::Phantom,
            (Tab::Main, Focus::Mute, DeviceModel::Mvx2uGen2, InputMode::Manual) => Focus::Mode,
            (Tab::Main, Focus::Gain, DeviceModel::Mvx2uGen2, InputMode::Manual) => Focus::Mute,
            (Tab::Main, Focus::GainLock, DeviceModel::Mvx2uGen2, InputMode::Manual) => Focus::Gain,
            (Tab::Main, Focus::MonitorMix, DeviceModel::Mvx2uGen2, InputMode::Manual) => {
                Focus::GainCheck
            }
            (Tab::Main, Focus::GainCheck, DeviceModel::Mvx2uGen2, InputMode::Manual) => {
                Focus::GainLock
            }
            (Tab::Main, Focus::Mode, DeviceModel::Mvx2uGen2, InputMode::Auto) => Focus::Phantom,
            (Tab::Main, Focus::Mute, DeviceModel::Mvx2uGen2, InputMode::Auto) => Focus::Mode,
            (Tab::Main, Focus::MonitorMix, DeviceModel::Mvx2uGen2, InputMode::Auto) => Focus::Mute,
            (Tab::Main, Focus::PlaybackMix, DeviceModel::Mvx2uGen2, _) => Focus::MonitorMix,
            (Tab::Main, Focus::Phantom, DeviceModel::Mvx2uGen2, _) => Focus::PlaybackMix,
            (Tab::Main, _, DeviceModel::Mvx2uGen2, _) => Focus::Mode,

            // ── MVX2U Gen 2 EQ reverse ────────────────────────────────────────
            (Tab::Eq, _, DeviceModel::Mvx2uGen2, InputMode::Auto) => Focus::Tone,
            (Tab::Eq, Focus::EqBandSelect, DeviceModel::Mvx2uGen2, InputMode::Manual) => {
                Focus::EqGain(self.eq_selected_band)
            }
            (Tab::Eq, Focus::EqGain(_), DeviceModel::Mvx2uGen2, InputMode::Manual) => {
                Focus::EqBandSelect
            }
            (Tab::Eq, _, DeviceModel::Mvx2uGen2, _) => Focus::EqBandSelect,

            // ── MVX2U Gen 2 Dynamics reverse ──────────────────────────────────
            (Tab::Dynamics, Focus::Limiter, DeviceModel::Mvx2uGen2, _) => Focus::Hpf,
            (Tab::Dynamics, Focus::Compressor, DeviceModel::Mvx2uGen2, _) => Focus::Limiter,
            (Tab::Dynamics, Focus::Denoiser, DeviceModel::Mvx2uGen2, InputMode::Manual) => {
                Focus::Compressor
            }
            (Tab::Dynamics, Focus::PopperStopper, DeviceModel::Mvx2uGen2, InputMode::Manual) => {
                Focus::Denoiser
            }
            (Tab::Dynamics, Focus::Hpf, DeviceModel::Mvx2uGen2, InputMode::Manual) => {
                Focus::PopperStopper
            }
            (Tab::Dynamics, Focus::Denoiser, DeviceModel::Mvx2uGen2, InputMode::Auto) => Focus::Hpf,
            (Tab::Dynamics, Focus::PopperStopper, DeviceModel::Mvx2uGen2, InputMode::Auto) => {
                Focus::Denoiser
            }
            (Tab::Dynamics, Focus::Hpf, DeviceModel::Mvx2uGen2, InputMode::Auto) => {
                Focus::PopperStopper
            }
            (Tab::Dynamics, _, DeviceModel::Mvx2uGen2, InputMode::Manual) => Focus::Limiter,
            (Tab::Dynamics, _, DeviceModel::Mvx2uGen2, _) => Focus::Denoiser,

            // ── MVX2U EQ reverse ──────────────────────────────────────────────
            (Tab::Eq, Focus::EqEnable, DeviceModel::Mvx2u, _) => {
                Focus::EqGain(self.eq_selected_band)
            }
            (Tab::Eq, Focus::EqBandSelect, DeviceModel::Mvx2u, _) => Focus::EqEnable,
            (Tab::Eq, Focus::EqBandEnable(_), DeviceModel::Mvx2u, _) => Focus::EqBandSelect,
            (Tab::Eq, Focus::EqGain(b), DeviceModel::Mvx2u, _) => Focus::EqBandEnable(*b),
            (Tab::Eq, _, DeviceModel::Mvx2u, _) => Focus::EqEnable,

            // ── MV6 Dynamics reverse ──────────────────────────────────────────
            (Tab::Dynamics, Focus::Denoiser, DeviceModel::Mv6 | DeviceModel::Mv6Gen2, _) => {
                Focus::Hpf
            }
            (Tab::Dynamics, Focus::PopperStopper, DeviceModel::Mv6 | DeviceModel::Mv6Gen2, _) => {
                Focus::Denoiser
            }
            (Tab::Dynamics, Focus::MuteBtnDisable, DeviceModel::Mv6 | DeviceModel::Mv6Gen2, _) => {
                Focus::PopperStopper
            }
            (Tab::Dynamics, Focus::Hpf, DeviceModel::Mv6 | DeviceModel::Mv6Gen2, _) => {
                Focus::MuteBtnDisable
            }
            (Tab::Dynamics, _, DeviceModel::Mv6 | DeviceModel::Mv6Gen2, _) => Focus::Denoiser,

            // ── MV7+ Main reverse
            (Tab::Main, Focus::Mode, DeviceModel::Mv7Plus, _) => Focus::PlaybackMix,
            (Tab::Main, Focus::Mute, DeviceModel::Mv7Plus, _) => Focus::Mode,
            (Tab::Main, Focus::Gain, DeviceModel::Mv7Plus, InputMode::Manual) => Focus::Mute,
            (Tab::Main, Focus::MonitorMix, DeviceModel::Mv7Plus, InputMode::Manual) => {
                Focus::GainCheck
            }
            (Tab::Main, Focus::GainCheck, DeviceModel::Mv7Plus, InputMode::Manual) => Focus::Gain,
            (Tab::Main, Focus::MonitorMix, DeviceModel::Mv7Plus, InputMode::Auto) => Focus::Mute,
            (Tab::Main, Focus::PlaybackMix, DeviceModel::Mv7Plus, _) => Focus::MonitorMix,
            (Tab::Main, _, DeviceModel::Mv7Plus, _) => Focus::Mode,

            // ── MV7+ Dynamics reverse ─────────────────────────────────────────
            (Tab::Dynamics, Focus::Limiter, DeviceModel::Mv7Plus, _) => Focus::Hpf,
            (Tab::Dynamics, Focus::Compressor, DeviceModel::Mv7Plus, _) => Focus::Limiter,
            (Tab::Dynamics, Focus::Denoiser, DeviceModel::Mv7Plus, _) => Focus::Compressor,
            (Tab::Dynamics, Focus::PopperStopper, DeviceModel::Mv7Plus, _) => Focus::Denoiser,
            (Tab::Dynamics, Focus::MuteBtnDisable, DeviceModel::Mv7Plus, _) => Focus::PopperStopper,
            (Tab::Dynamics, Focus::Hpf, DeviceModel::Mv7Plus, _) => Focus::MuteBtnDisable,
            (Tab::Dynamics, _, DeviceModel::Mv7Plus, _) => Focus::Limiter,

            // ── MV7 Main reverse ──────────────────────────────────────────────
            (Tab::Main, Focus::Mode, DeviceModel::Mv7, _) => Focus::Lock,
            (Tab::Main, Focus::Mute, DeviceModel::Mv7, _) => Focus::Mode,
            (Tab::Main, Focus::Gain, DeviceModel::Mv7, InputMode::Manual) => Focus::Mute,
            (Tab::Main, Focus::AutoPosition, DeviceModel::Mv7, InputMode::Auto) => Focus::Mute,
            (Tab::Main, Focus::AutoTone, DeviceModel::Mv7, InputMode::Auto) => Focus::AutoPosition,
            (Tab::Main, Focus::MonitorMix, DeviceModel::Mv7, InputMode::Manual) => Focus::GainCheck,
            (Tab::Main, Focus::GainCheck, DeviceModel::Mv7, InputMode::Manual) => Focus::Gain,
            (Tab::Main, Focus::MonitorMix, DeviceModel::Mv7, InputMode::Auto) => Focus::AutoTone,
            (Tab::Main, Focus::Lock, DeviceModel::Mv7, _) => Focus::MonitorMix,
            (Tab::Main, _, DeviceModel::Mv7, _) => Focus::Mode,

            // ── MV7 EQ, Dynamics, LED reverse ─────────────────────────────────
            (Tab::Eq, _, DeviceModel::Mv7, _) => Focus::EqPreset,
            (Tab::Dynamics, Focus::Compressor, DeviceModel::Mv7, _) => Focus::Limiter,
            (Tab::Dynamics, _, DeviceModel::Mv7, _) => Focus::Compressor,
            (Tab::Led, Focus::LedNightMode, DeviceModel::Mv7, _) => Focus::LedLiveMeter,
            (Tab::Led, _, DeviceModel::Mv7, _) => Focus::LedNightMode,

            // ── Reverb tab reverse (MV7+ only)
            (Tab::Reverb, Focus::ReverbOutput, _, _) => Focus::ReverbIntensity,
            (Tab::Reverb, Focus::ReverbMonitor, _, _) => Focus::ReverbOutput,
            (Tab::Reverb, Focus::ReverbPreset, _, _) => Focus::ReverbMonitor,
            (Tab::Reverb, Focus::ReverbIntensity, _, _) => Focus::ReverbPreset,
            (Tab::Reverb, _, _, _) => Focus::ReverbOutput,

            // ── LED tab reverse (MV7+ only)
            (Tab::Led, Focus::LedBehavior, _, _) => self.led_last_color_focus(),
            (Tab::Led, Focus::LedBrightness, _, _) => Focus::LedBehavior,
            (Tab::Led, Focus::LedTheme, _, _) => Focus::LedBrightness,
            (Tab::Led, Focus::LedSolidR, _, _) => Focus::LedTheme,
            (Tab::Led, Focus::LedSolidG, _, _) => Focus::LedSolidR,
            (Tab::Led, Focus::LedSolidB, _, _) => Focus::LedSolidG,
            (Tab::Led, Focus::LedPulsingR, _, _) => Focus::LedTheme,
            (Tab::Led, Focus::LedPulsingG, _, _) => Focus::LedPulsingR,
            (Tab::Led, Focus::LedPulsingB, _, _) => Focus::LedPulsingG,
            (Tab::Led, Focus::LedLiveEdgeR, _, _) => Focus::LedTheme,
            (Tab::Led, Focus::LedLiveEdgeG, _, _) => Focus::LedLiveEdgeR,
            (Tab::Led, Focus::LedLiveEdgeB, _, _) => Focus::LedLiveEdgeG,
            (Tab::Led, Focus::LedLiveMiddleR, _, _) => Focus::LedLiveEdgeB,
            (Tab::Led, Focus::LedLiveMiddleG, _, _) => Focus::LedLiveMiddleR,
            (Tab::Led, Focus::LedLiveMiddleB, _, _) => Focus::LedLiveMiddleG,
            (Tab::Led, Focus::LedLiveInteriorR, _, _) => Focus::LedLiveMiddleB,
            (Tab::Led, Focus::LedLiveInteriorG, _, _) => Focus::LedLiveInteriorR,
            (Tab::Led, Focus::LedLiveInteriorB, _, _) => Focus::LedLiveInteriorG,
            (Tab::Led, _, _, _) => Focus::LedBehavior,

            // ── MVX2U Dynamics reverse ────────────────────────────────────────
            (Tab::Dynamics, Focus::Limiter, DeviceModel::Mvx2u, _) => Focus::Hpf,
            (Tab::Dynamics, Focus::Compressor, DeviceModel::Mvx2u, _) => Focus::Limiter,
            (Tab::Dynamics, Focus::Hpf, DeviceModel::Mvx2u, _) => Focus::Compressor,
            (Tab::Dynamics, _, DeviceModel::Mvx2u, _) => Focus::Limiter,

            (Tab::Presets, Focus::PresetName(0), _, _) => Focus::PresetActions(PRESET_COUNT - 1),
            (Tab::Presets, Focus::PresetName(i), _, _) => Focus::PresetActions(i - 1),
            (Tab::Presets, Focus::PresetActions(i), _, _) => Focus::PresetName(*i),
            (Tab::Presets, _, _, _) => Focus::PresetName(0),

            (Tab::Info, _, _, _) => self.info_step(false),
        };
    }

    // ── LED focus helpers ─────────────────────────────────────────────────────

    /// First focusable color control given current behavior + theme, or LedBehavior if none.
    fn led_first_color_focus(&self) -> Focus {
        let ds = &self.device_state;
        match ds.led_behavior {
            LedBehavior::Solid if ds.led_solid_theme == LedSolidTheme::Custom => Focus::LedSolidR,
            LedBehavior::Pulsing if ds.led_pulsing_theme == LedPulsingTheme::Custom => {
                Focus::LedPulsingR
            }
            LedBehavior::Live if ds.led_live_theme == LedLiveTheme::Custom => Focus::LedLiveEdgeR,
            _ => Focus::LedBehavior,
        }
    }

    /// Last focusable color control given current behavior + theme, or LedTheme if none.
    fn led_last_color_focus(&self) -> Focus {
        let ds = &self.device_state;
        match ds.led_behavior {
            LedBehavior::Solid if ds.led_solid_theme == LedSolidTheme::Custom => Focus::LedSolidB,
            LedBehavior::Pulsing if ds.led_pulsing_theme == LedPulsingTheme::Custom => {
                Focus::LedPulsingB
            }
            LedBehavior::Live if ds.led_live_theme == LedLiveTheme::Custom => {
                Focus::LedLiveInteriorB
            }
            _ => Focus::LedTheme,
        }
    }

    // ── Value adjustment helpers ──────────────────────────────────────────────
    /// Increment the focused parameter by `delta` (usually ±1). Returns `None`
    /// when the control isn't adjustable, or when it is already at its
    /// floor/ceiling while connected with read settings (while unread or
    /// disconnected, the action is still returned so `handle_key()` refuses it
    /// with a reason).
    pub fn adjust_focused(&mut self, delta: i32) -> Option<DeviceAction> {
        if self.shows_no_controls() {
            return None;
        }
        // Only skip a clamped no-op while the settings are read and the device
        // is connected; otherwise return the action so `handle_key()` refuses
        // it with the unread or disconnected status.
        let emit_clamped = self.state_unread || self.shown_disconnected();
        let step_u8 = |value: &mut u8, delta: i32, min: u8, max: u8| -> Option<u8> {
            let next = i32::from(*value)
                .saturating_add(delta)
                .clamp(i32::from(min), i32::from(max)) as u8;
            (next != *value || emit_clamped).then(|| {
                *value = next;
                next
            })
        };
        let step_rgb =
            |rgb: &mut [u8; 3], channel: usize, delta: i32, action: fn([u8; 3]) -> DeviceAction| {
                step_u8(&mut rgb[channel], delta, 0, 255).map(|_| action(*rgb))
            };
        match self.focus {
            Focus::Gain => {
                if self.gain_locked() {
                    self.report_gain_locked();
                    return None;
                }
                let step = i32::from(self.device_model.gain_step_tenths());
                let moved = i32::from(self.device_state.gain_tenths)
                    .saturating_add(delta.saturating_mul(step))
                    .max(0);
                // Land on the step grid even if the device reported an off-grid value.
                let next = self
                    .device_model
                    .snap_gain_tenths(u16::try_from(moved).unwrap_or(u16::MAX));
                (next != self.device_state.gain_tenths || emit_clamped).then(|| {
                    self.device_state.gain_tenths = next;
                    DeviceAction::SetGain(next)
                })
            }
            Focus::MonitorMix => step_u8(&mut self.device_state.monitor_mix, delta, 0, 100)
                .map(DeviceAction::SetMonitorMix),
            Focus::PlaybackMix => {
                // Unread, it holds a default: a step would write from that.
                if self.playback_unread() {
                    self.report_unavailable_playback();
                    return None;
                }
                step_u8(&mut self.device_state.playback_mix, delta, 0, 100)
                    .map(DeviceAction::SetMv7PlaybackMix)
            }
            Focus::ReverbIntensity => {
                step_u8(&mut self.device_state.reverb_intensity, delta, 0, 100)
                    .map(DeviceAction::SetMv7ReverbIntensity)
            }
            // Enter toggles the Denoiser; ←/→ sets its level where it has one.
            Focus::Denoiser if self.device_model.has_denoiser_level() => {
                step_u8(&mut self.device_state.denoiser_level, delta, 1, 100)
                    .map(DeviceAction::SetDenoiserLevel)
            }
            Focus::Tone => {
                let next = i32::from(self.device_state.tone)
                    .saturating_add(delta)
                    .clamp(-10, 10) as i8;
                (next != self.device_state.tone || emit_clamped).then(|| {
                    self.device_state.tone = next;
                    DeviceAction::SetMv6Tone(next)
                })
            }
            Focus::LedSolidR => step_rgb(
                &mut self.device_state.led_solid_rgb,
                0,
                delta,
                DeviceAction::SetMv7LedSolidRgb,
            ),
            Focus::LedSolidG => step_rgb(
                &mut self.device_state.led_solid_rgb,
                1,
                delta,
                DeviceAction::SetMv7LedSolidRgb,
            ),
            Focus::LedSolidB => step_rgb(
                &mut self.device_state.led_solid_rgb,
                2,
                delta,
                DeviceAction::SetMv7LedSolidRgb,
            ),
            Focus::LedPulsingR => step_rgb(
                &mut self.device_state.led_pulsing_rgb,
                0,
                delta,
                DeviceAction::SetMv7LedPulsingRgb,
            ),
            Focus::LedPulsingG => step_rgb(
                &mut self.device_state.led_pulsing_rgb,
                1,
                delta,
                DeviceAction::SetMv7LedPulsingRgb,
            ),
            Focus::LedPulsingB => step_rgb(
                &mut self.device_state.led_pulsing_rgb,
                2,
                delta,
                DeviceAction::SetMv7LedPulsingRgb,
            ),
            Focus::LedLiveEdgeR => step_rgb(
                &mut self.device_state.led_live_edge_rgb,
                0,
                delta,
                DeviceAction::SetMv7LedLiveEdgeRgb,
            ),
            Focus::LedLiveEdgeG => step_rgb(
                &mut self.device_state.led_live_edge_rgb,
                1,
                delta,
                DeviceAction::SetMv7LedLiveEdgeRgb,
            ),
            Focus::LedLiveEdgeB => step_rgb(
                &mut self.device_state.led_live_edge_rgb,
                2,
                delta,
                DeviceAction::SetMv7LedLiveEdgeRgb,
            ),
            Focus::LedLiveMiddleR => step_rgb(
                &mut self.device_state.led_live_middle_rgb,
                0,
                delta,
                DeviceAction::SetMv7LedLiveMiddleRgb,
            ),
            Focus::LedLiveMiddleG => step_rgb(
                &mut self.device_state.led_live_middle_rgb,
                1,
                delta,
                DeviceAction::SetMv7LedLiveMiddleRgb,
            ),
            Focus::LedLiveMiddleB => step_rgb(
                &mut self.device_state.led_live_middle_rgb,
                2,
                delta,
                DeviceAction::SetMv7LedLiveMiddleRgb,
            ),
            Focus::LedLiveInteriorR => step_rgb(
                &mut self.device_state.led_live_interior_rgb,
                0,
                delta,
                DeviceAction::SetMv7LedLiveInteriorRgb,
            ),
            Focus::LedLiveInteriorG => step_rgb(
                &mut self.device_state.led_live_interior_rgb,
                1,
                delta,
                DeviceAction::SetMv7LedLiveInteriorRgb,
            ),
            Focus::LedLiveInteriorB => step_rgb(
                &mut self.device_state.led_live_interior_rgb,
                2,
                delta,
                DeviceAction::SetMv7LedLiveInteriorRgb,
            ),
            Focus::EqBandSelect => {
                if delta > 0 {
                    self.eq_selected_band = (self.eq_selected_band + 1) % 5;
                } else {
                    self.eq_selected_band = (self.eq_selected_band + 4) % 5;
                }
                None
            }
            Focus::EqGain(b) => {
                let model = self.device_model;
                let band = &mut self.device_state.eq_bands[b];
                let moved = i32::from(band.gain_db)
                    .saturating_add(delta.saturating_mul(i32::from(model.eq_step_tenths())));
                // Land on the step grid even if the device reported an off-grid value.
                let next = model.snap_eq_gain_tenths(moved.clamp(-80, 60) as i16);
                (next != band.gain_db || emit_clamped).then(|| {
                    band.gain_db = next;
                    DeviceAction::SetEqBandGain(b, next)
                })
            }
            _ => None,
        }
    }

    /// Toggle or cycle the focused control: once for a key, or as many times
    /// as a clicked pill is from the active one (`pill_presses`), sending only
    /// the last value. A click on the active pill is no press, and sends nothing.
    /// Every press goes to the control focused now, so a control whose toggle
    /// moves focus (Mode) must never be more than one press from any option.
    pub fn toggle_focused(&mut self) -> Option<DeviceAction> {
        if self.shows_no_controls() {
            return None;
        }
        let mut action = None;
        for _ in 0..self.pill_presses.take().unwrap_or(1) {
            action = self.toggle_once();
        }
        action
    }

    /// Toggle the focused boolean control, or step it to its next option.
    fn toggle_once(&mut self) -> Option<DeviceAction> {
        match self.focus {
            Focus::Mode => {
                self.device_state.mode = match self.device_state.mode {
                    InputMode::Auto => InputMode::Manual,
                    InputMode::Manual => InputMode::Auto,
                };
                // The new mode's first control: its Auto Level rows, or Gain.
                // A mode with no rows of its own keeps focus on Mode, so a
                // second Enter switches back instead of unmuting the mic.
                self.focus = match self.device_state.mode {
                    InputMode::Manual => Focus::Gain,
                    InputMode::Auto => match self.device_model {
                        DeviceModel::Mvx2u | DeviceModel::Mv7 => Focus::AutoPosition,
                        DeviceModel::Mv6Gen2 => Focus::AutoGain,
                        DeviceModel::Mvx2uGen2 | DeviceModel::Mv6 | DeviceModel::Mv7Plus => {
                            Focus::Mode
                        }
                    },
                };
                Some(DeviceAction::SetMode(self.device_state.mode))
            }
            Focus::AutoPosition => {
                self.device_state.auto_position = self.device_state.auto_position.cycle_next();
                Some(DeviceAction::SetAutoPosition(
                    self.device_state.auto_position,
                ))
            }
            Focus::AutoTone => {
                self.device_state.auto_tone = self.device_state.auto_tone.cycle_next();
                Some(DeviceAction::SetAutoTone(self.device_state.auto_tone))
            }
            Focus::AutoGain => {
                self.device_state.auto_gain = self.device_state.auto_gain.cycle_next();
                Some(DeviceAction::SetAutoGain(self.device_state.auto_gain))
            }
            // The mic sets the preset's mode, Denoiser and Popper Stopper itself;
            // mirror that so the screen matches without a refresh.
            Focus::MicPreset => {
                let next = MicPreset::matching(&self.device_state)
                    .map_or(MicPreset::Speech, MicPreset::cycle_next);
                next.apply_to(&mut self.device_state);
                Some(DeviceAction::SetMicPreset(next))
            }
            Focus::ToneMode => {
                self.device_state.tone_advanced = !self.device_state.tone_advanced;
                Some(DeviceAction::SetToneMode(self.device_state.tone_advanced))
            }
            Focus::AdaptationRate => {
                self.device_state.adaptation_rate_fast = !self.device_state.adaptation_rate_fast;
                Some(DeviceAction::SetAdaptationRate(
                    self.device_state.adaptation_rate_fast,
                ))
            }
            Focus::Mute => {
                self.device_state.muted = !self.device_state.muted;
                Some(DeviceAction::SetMute(self.device_state.muted))
            }
            Focus::Phantom => {
                self.device_state.phantom_power = !self.device_state.phantom_power;
                Some(DeviceAction::SetPhantom(self.device_state.phantom_power))
            }
            Focus::Lock => {
                self.device_state.locked = !self.device_state.locked;
                Some(DeviceAction::SetLock(self.device_state.locked))
            }
            Focus::EqEnable => {
                self.device_state.eq_enabled = !self.device_state.eq_enabled;
                Some(DeviceAction::SetEqEnable(self.device_state.eq_enabled))
            }
            Focus::EqBandEnable(b) => {
                self.device_state.eq_bands[b].enabled = !self.device_state.eq_bands[b].enabled;
                Some(DeviceAction::SetEqBandEnable(
                    b,
                    self.device_state.eq_bands[b].enabled,
                ))
            }
            Focus::Limiter => {
                let Some(enabled) = self.device_state.limiter_enabled else {
                    self.report_unavailable_limiter();
                    return None;
                };
                self.device_state.limiter_enabled = Some(!enabled);
                Some(DeviceAction::SetLimiter(!enabled))
            }
            Focus::Compressor => {
                self.device_state.compressor = self.device_state.compressor.cycle_next();
                Some(DeviceAction::SetCompressor(self.device_state.compressor))
            }
            Focus::Hpf => {
                self.device_state.hpf = self.device_state.hpf.cycle_next();
                Some(DeviceAction::SetHpf(self.device_state.hpf))
            }
            // ── MV6-family Dynamics controls (also MVX2U Gen 2, MV7+) ─────────
            Focus::Denoiser => {
                self.device_state.denoiser_enabled = !self.device_state.denoiser_enabled;
                Some(DeviceAction::SetMv6Denoiser(
                    self.device_state.denoiser_enabled,
                ))
            }
            Focus::PopperStopper => {
                self.device_state.popper_stopper_enabled =
                    !self.device_state.popper_stopper_enabled;
                Some(DeviceAction::SetMv6PopperStopper(
                    self.device_state.popper_stopper_enabled,
                ))
            }
            Focus::MuteBtnDisable => {
                let Some(disabled) = self.device_state.mute_btn_disabled else {
                    self.report_unavailable_mute_button();
                    return None;
                };
                self.device_state.mute_btn_disabled = Some(!disabled);
                Some(DeviceAction::SetMv6MuteBtnDisable(!disabled))
            }
            Focus::ReverbOutput => {
                self.device_state.reverb_on_output = !self.device_state.reverb_on_output;
                Some(DeviceAction::SetMv7ReverbOutput(
                    self.device_state.reverb_on_output,
                ))
            }
            Focus::ReverbMonitor => {
                self.device_state.reverb_monitoring = !self.device_state.reverb_monitoring;
                Some(DeviceAction::SetMv7ReverbMonitor(
                    self.device_state.reverb_monitoring,
                ))
            }
            Focus::ReverbPreset => {
                self.device_state.reverb_type = self.device_state.reverb_type.cycle_next();
                Some(DeviceAction::SetMv7ReverbPreset(
                    self.device_state.reverb_type,
                ))
            }
            Focus::GainCheck => {
                self.toggle_gain_check();
                None
            }
            Focus::GainLock => {
                self.device_state.mv6_gain_locked = !self.device_state.mv6_gain_locked;
                Some(DeviceAction::SetMv6GainLock(
                    self.device_state.mv6_gain_locked,
                ))
            }
            Focus::LedBehavior => {
                self.device_state.led_behavior = self.device_state.led_behavior.cycle_next();
                Some(DeviceAction::SetMv7LedBehavior(
                    self.device_state.led_behavior,
                ))
            }
            Focus::LedBrightness => {
                self.device_state.led_brightness = self.device_state.led_brightness.cycle_next();
                Some(DeviceAction::SetMv7LedBrightness(
                    self.device_state.led_brightness,
                ))
            }
            Focus::LedTheme => match self.device_state.led_behavior {
                LedBehavior::Live => {
                    self.device_state.led_live_theme =
                        self.device_state.led_live_theme.cycle_next();
                    Some(DeviceAction::SetMv7LedLiveTheme(
                        self.device_state.led_live_theme,
                    ))
                }
                LedBehavior::Solid => {
                    self.device_state.led_solid_theme =
                        self.device_state.led_solid_theme.cycle_next();
                    Some(DeviceAction::SetMv7LedSolidTheme(
                        self.device_state.led_solid_theme,
                    ))
                }
                LedBehavior::Pulsing => {
                    self.device_state.led_pulsing_theme =
                        self.device_state.led_pulsing_theme.cycle_next();
                    Some(DeviceAction::SetMv7LedPulsingTheme(
                        self.device_state.led_pulsing_theme,
                    ))
                }
            },
            // ── MV7 controls ──────────────────────────────────────────────────
            Focus::EqPreset => {
                self.device_state.eq_preset = self.device_state.eq_preset.cycle_next();
                Some(DeviceAction::SetEqPreset(self.device_state.eq_preset))
            }
            Focus::LedLiveMeter => {
                self.device_state.led_live_meter = !self.device_state.led_live_meter;
                Some(DeviceAction::SetLedLiveMeter(
                    self.device_state.led_live_meter,
                ))
            }
            Focus::LedNightMode => {
                self.device_state.led_night_mode = !self.device_state.led_night_mode;
                Some(DeviceAction::SetLedNightMode(
                    self.device_state.led_night_mode,
                ))
            }
            // Loading first shows what it would change; the box's Enter loads.
            // Not before a readback: it would compare against defaults.
            Focus::PresetActions(i) => {
                if self.presets[i].is_some() {
                    if self.shown_disconnected() {
                        self.set_err(self.disconnected_refusal());
                    } else if self.state_unread {
                        self.set_err(STATE_UNREAD_HINT);
                    } else {
                        self.confirming_preset_load = Some(i);
                    }
                }
                None
            }
            _ => None,
        }
    }

    // ── What the TUI offers ───────────────────────────────────────────────────

    /// Whether the TUI could send an action of `action`'s kind right now: a
    /// key sends it, or ←/→ or Enter on a control of a tab this model shows and
    /// hasn't locked. The command line's write flags refuse the rest, so a
    /// script reaches no setting the model lacks, nor one the screen hides in
    /// its current mode, tone mode or LED theme or behind Gain Lock, nor the
    /// MV6's Playback Level while its read goes unanswered.
    pub fn offers(&self, action: &DeviceAction) -> bool {
        use DeviceAction::*;
        match action {
            SavePreset(_) | LoadPreset(_) | DeletePreset(_) | PersistPresetName(_) | Refresh => {
                true
            }
            // Sent by the presence poll, never by a key.
            Reconnect => false,
            RenameDevice(_) => self.device_model.has_device_rename(),
            FactoryReset => self.supports_factory_reset(),
            FlattenEq => !self.is_tab_locked(Tab::Eq) && self.eq_bands_shown(),
            SetGain(_)
            | SetMode(_)
            | SetAutoPosition(_)
            | SetAutoTone(_)
            | SetAutoGain(_)
            | SetMute(_)
            | SetPhantom(_)
            | SetLock(_)
            | SetLimiter(_)
            | SetCompressor(_)
            | SetHpf(_)
            | SetEqEnable(_)
            | SetEqBandEnable(..)
            | SetEqBandGain(..)
            | SetMv6Denoiser(_)
            | SetMv6PopperStopper(_)
            | SetMv6MuteBtnDisable(_)
            | SetMv6Tone(_)
            | SetMv6GainLock(_)
            | SetMonitorMix(_)
            | SetMv7PlaybackMix(_)
            | SetAdaptationRate(_)
            | SetDenoiserLevel(_)
            | SetToneMode(_)
            | SetMicPreset(_)
            | SetMv7ReverbOutput(_)
            | SetMv7ReverbMonitor(_)
            | SetMv7ReverbPreset(_)
            | SetMv7ReverbIntensity(_)
            | SetMv7LedBehavior(_)
            | SetMv7LedBrightness(_)
            | SetMv7LedLiveTheme(_)
            | SetMv7LedSolidTheme(_)
            | SetMv7LedPulsingTheme(_)
            | SetMv7LedSolidRgb(_)
            | SetMv7LedPulsingRgb(_)
            | SetMv7LedLiveEdgeRgb(_)
            | SetMv7LedLiveMiddleRgb(_)
            | SetMv7LedLiveInteriorRgb(_)
            | SetEqPreset(_)
            | SetLedLiveMeter(_)
            | SetLedNightMode(_) => self.a_control_sends(action),
        }
    }

    /// Whether ←/→ or Enter on a control the TUI shows now sends an action of
    /// `action`'s kind. Walks every unlocked tab's focus cycle and tries each
    /// control on a scratch copy, since adjusting one changes the state.
    fn a_control_sends(&self, action: &DeviceAction) -> bool {
        let kind = std::mem::discriminant(action);
        let presses: [fn(&mut App) -> Option<DeviceAction>; 3] = [
            |app| app.adjust_focused(1),
            |app| app.adjust_focused(-1),
            App::toggle_focused,
        ];
        let mut walker = self.scratch();
        // Reused for every press: each resets the state, tab, focus and band
        // below. adjust_focused() and toggle_focused() read other fields too:
        // `unread_gets`, which scratch() copies, and the presets,
        // `state_unread` and the gain check's fields, left at their defaults.
        // Enter on the gain check starts it, but that control never sends an
        // action. Reset more here if a press starts changing a field that
        // changes what a later press sends (name editing, the factory-reset
        // confirmation).
        let mut probe = self.scratch();
        for tab in Tab::ALL {
            if self.is_tab_locked(tab) {
                continue;
            }
            walker.active_tab = tab;
            walker.reset_focus_for_tab();
            let mut seen = Vec::new();
            while !seen.contains(&walker.focus) {
                seen.push(walker.focus);
                for press in presses {
                    probe.device_state.clone_from(&self.device_state);
                    probe.active_tab = tab;
                    probe.focus = walker.focus;
                    probe.eq_selected_band = walker.eq_selected_band;
                    if press(&mut probe).is_some_and(|sent| std::mem::discriminant(&sent) == kind) {
                        return true;
                    }
                }
                walker.focus_next();
            }
        }
        false
    }

    /// A copy of the model and settings for `a_control_sends()`, and the CLI's
    /// `check_writes()`, to change: the model, the settings and which reads
    /// went unanswered, which is what `offers()` depends on.
    pub(crate) fn scratch(&self) -> App {
        App {
            device_model: self.device_model,
            // Cloned so the walk can change it without touching the real state.
            device_state: self.device_state.clone(),
            // Cloned too: the Playback Level control refuses while it's unread.
            unread_gets: self.unread_gets.clone(),
            ..App::default()
        }
    }
}

/// Status while the first readback waits for another shurectl
/// (`App::waiting_for_device`).
pub const WAITING_FOR_DEVICE: &str =
    "Another shurectl has the device. Your settings show as soon as it's done.";

/// Status for a write refused because the device's settings haven't been read,
/// and the TUI's note after a mute that still goes through then.
/// `main.rs::unread_hint()` words it with Esc first, as one phrase.
pub const STATE_UNREAD_HINT: &str = "Settings not read yet — press r to retry.";

/// Status for `g` outside Manual mode.
const GAIN_CHECK_AUTO: &str =
    "Gain check works in Manual mode; in Auto Level the device sets its own gain.";

/// Why a setting the readback got no usable answer for can't be changed or
/// loaded, worded the same for every setting.
const UNREAD_REASON: &str = "its state could not be read";

/// Status for a change to `setting` refused because its state wasn't read.
fn unavailable(setting: &str) -> String {
    format!("{setting} unavailable: {UNREAD_REASON}")
}

/// Status note for a preset's `setting` skipped because its state wasn't read.
pub fn not_loaded(setting: &str) -> String {
    format!(" {setting} not loaded: {UNREAD_REASON}.")
}

/// Commands to send to the device, produced by App but executed by main.
#[derive(Debug)]
pub enum DeviceAction {
    /// Gain in tenths of a dB.
    SetGain(u16),
    SetMode(InputMode),
    SetAutoPosition(MicPosition),
    SetAutoTone(AutoTone),
    SetAutoGain(AutoGain),
    SetMute(bool),
    SetPhantom(bool),
    SetLock(bool),
    SetLimiter(bool),
    SetCompressor(CompressorPreset),
    SetHpf(HpfFrequency),
    SetEqEnable(bool),
    /// `usize` is band index 0–4.
    SetEqBandEnable(usize, bool),
    /// `usize` is band index 0–4; `i16` is gain in tenths of dB (−80..+60).
    /// On the model's `eq_step_tenths()` grid.
    SetEqBandGain(usize, i16),
    // ── Named for the MV6, which had them first ───────────────────────────────
    SetMv6Denoiser(bool),
    SetMv6PopperStopper(bool),
    SetMv6MuteBtnDisable(bool),
    /// Tone in steps of 1 (−10 to +10); displayed as × 10%.
    SetMv6Tone(i8),
    SetMv6GainLock(bool),
    /// Monitor Mix, 0–100%: the mic ↔ playback balance on the MVX2U Gen 1 and
    /// MV7, Mic Level on models with `has_playback_mix()`. The Gen 1 balance is
    /// FEAT_MIX prefix 0x01 with the standard header; the Mic Level is prefix
    /// 0x00 with HDR_CONSTANT=0x00.
    SetMonitorMix(u8),
    /// Playback Level, 0–100% (models with `has_playback_mix()`).
    SetMv7PlaybackMix(u8),
    // ── MV6 Gen 2 actions ─────────────────────────────────────────────────────
    /// Auto Level Adaptation Rate: false = Slow, true = Fast.
    SetAdaptationRate(bool),
    /// Denoiser level, 1–100%.
    SetDenoiserLevel(u8),
    /// Tone mode: false = Simple (Tone slider), true = Advanced (5-band EQ).
    SetToneMode(bool),
    /// Select a built-in preset; the mic applies its settings.
    SetMicPreset(MicPreset),
    // ── MV7+ exclusive actions ────────────────────────────────────────────────
    SetMv7ReverbOutput(bool),
    SetMv7ReverbMonitor(bool),
    SetMv7ReverbPreset(ReverbType),
    SetMv7ReverbIntensity(u8),
    SetMv7LedBehavior(LedBehavior),
    SetMv7LedBrightness(LedBrightness),
    SetMv7LedLiveTheme(LedLiveTheme),
    SetMv7LedSolidTheme(LedSolidTheme),
    SetMv7LedPulsingTheme(LedPulsingTheme),
    SetMv7LedSolidRgb([u8; 3]),
    SetMv7LedPulsingRgb([u8; 3]),
    SetMv7LedLiveEdgeRgb([u8; 3]),
    SetMv7LedLiveMiddleRgb([u8; 3]),
    SetMv7LedLiveInteriorRgb([u8; 3]),
    // ── MV7 exclusive actions ─────────────────────────────────────────────────
    SetEqPreset(EqPreset),
    SetLedLiveMeter(bool),
    SetLedNightMode(bool),
    // ── Preset actions ────────────────────────────────────────────────────────
    SavePreset(usize),
    LoadPreset(usize),
    DeletePreset(usize),
    /// Write the (already in-memory-updated) preset name for slot `usize` back to disk.
    PersistPresetName(usize),
    /// Write a new user-set name to the device.
    RenameDevice(String),
    /// Zero all 5 EQ band gains. Gen 1: leaves EQ master and per-band enables untouched.
    FlattenEq,
    Refresh,
    /// Open the device again after it was unplugged and plugged back in, and
    /// load its state. Sent by main's presence poll rather than a key.
    Reconnect,
    /// Send a factory reset command (MV7+, MV6 Gen 2, MVX2U Gen 2). Device disconnects immediately after.
    FactoryReset,
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── reset_focus_for_tab (exercised via next_tab / prev_tab) ──────────────

    #[test]
    fn info_tab_focuses_device_name_only_where_rename_is_supported() {
        for (model, expected) in [
            (DeviceModel::Mvx2uGen2, Focus::DeviceName),
            (DeviceModel::Mv7Plus, Focus::DeviceName),
            (DeviceModel::Mv7, Focus::FactoryReset),
        ] {
            let mut app = App {
                device_model: model,
                active_tab: Tab::Presets,
                ..App::default()
            };
            app.next_tab();
            assert_eq!(app.active_tab, Tab::Info);
            assert_eq!(app.focus, expected, "{model:?}");
        }
    }

    #[test]
    fn info_tab_focus_moves_between_device_name_and_factory_reset() {
        let mut app = App {
            device_model: DeviceModel::Mv7Plus,
            active_tab: Tab::Info,
            focus: Focus::DeviceName,
            ..App::default()
        };
        app.focus_next();
        assert_eq!(app.focus, Focus::FactoryReset);
        app.focus_next();
        assert_eq!(app.focus, Focus::DeviceName);
        app.focus_prev();
        assert_eq!(app.focus, Focus::FactoryReset);
        app.device_model = DeviceModel::Mv6;
        app.focus = Focus::DeviceName;
        app.focus_next();
        assert_eq!(app.focus, Focus::DeviceName, "the MV6 has no factory reset");
    }

    /// The Info tab of `model`, its device on 1.2.0.6 and Shure's archive
    /// listing 1.3.0 for every compared model.
    fn info_with_update(model: DeviceModel) -> App {
        let mut app = App {
            device_model: model,
            active_tab: Tab::Info,
            latest_firmware: Some(crate::firmware::newest_for_every_model("1.3.0")),
            ..App::default()
        };
        app.device_state.firmware_version = "1.2.0.6".into();
        app
    }

    /// The Firmware row sits between Device Name and Factory Reset, as drawn,
    /// and is a stop only while an update is available.
    #[test]
    fn info_tab_firmware_row_is_a_focus_stop_only_with_an_update() {
        let mut app = info_with_update(DeviceModel::Mvx2uGen2);
        assert_focus_cycle(
            &mut app,
            &[
                Focus::DeviceName,
                Focus::Firmware,
                Focus::FactoryReset,
                Focus::DeviceName,
            ],
        );
        let mut mv6 = info_with_update(DeviceModel::Mv6);
        assert_focus_cycle(
            &mut mv6,
            &[Focus::DeviceName, Focus::Firmware, Focus::DeviceName],
        );
        // Not compared: never a stop, whatever the archive says.
        let mut mv7 = info_with_update(DeviceModel::Mv7);
        mv7.reset_focus_for_tab();
        assert_eq!(mv7.focus_ring(), vec![Focus::FactoryReset]);
        app.latest_firmware = None;
        assert_focus_cycle(
            &mut app,
            &[Focus::DeviceName, Focus::FactoryReset, Focus::DeviceName],
        );
    }

    /// Never read on this connection, or unplugged, the version shown is from
    /// before an unplug, after which the device may run the update: no badge,
    /// no notice.
    #[test]
    fn no_firmware_update_shows_while_the_settings_are_unread_or_unplugged() {
        let mut app = info_with_update(DeviceModel::Mvx2uGen2);
        app.firmware_notice_visible = true;
        assert_eq!(app.firmware_update(), Some("1.3.0"));
        app.settings_never_read = true;
        assert_eq!(app.firmware_update(), None);
        assert!(!app.firmware_notice_open());
        // Unplugged after a read, perhaps to be updated on the phone.
        app.settings_never_read = false;
        app.device_connected = false;
        assert_eq!(app.firmware_update(), None);
    }

    /// A readback that finds the update installed closes the notice and moves
    /// focus off the Firmware row, which is no longer a stop.
    #[test]
    fn settle_focus_leaves_the_firmware_row_once_the_update_is_installed() {
        let mut app = info_with_update(DeviceModel::Mv7Plus);
        app.focus = Focus::Firmware;
        app.firmware_notice_visible = true;
        app.settle_focus();
        assert_eq!(app.focus, Focus::Firmware, "nothing changed");
        assert!(app.firmware_notice_open());
        app.device_state.firmware_version = "1.3.0.4".into();
        app.settle_focus();
        assert_eq!(app.focus, Focus::DeviceName);
        assert!(!app.firmware_notice_visible);
    }

    #[test]
    fn eq_tab_focus_cycles_enable_band_select_enable_gain() {
        let mut app = App {
            active_tab: Tab::Eq,
            focus: Focus::EqEnable,
            eq_selected_band: 0,
            ..App::default()
        };

        // Forward: EqEnable → EqBandSelect → EqBandEnable(0) → EqGain(0) → EqEnable
        app.focus_next();
        assert_eq!(app.focus, Focus::EqBandSelect);
        app.focus_next();
        assert_eq!(app.focus, Focus::EqBandEnable(0));
        app.focus_next();
        assert_eq!(app.focus, Focus::EqGain(0));
        app.focus_next();
        assert_eq!(app.focus, Focus::EqEnable);

        // Backward from EqEnable wraps to EqGain
        app.focus_prev();
        assert_eq!(app.focus, Focus::EqGain(0));
    }

    #[test]
    fn main_tab_manual_mode_focus_cycles_forward_and_back() {
        // Manual: Mode → Mute → Gain → GainCheck → MonitorMix → Phantom → Lock → Mode
        let forward = [
            Focus::Mode,
            Focus::Mute,
            Focus::Gain,
            Focus::GainCheck,
            Focus::MonitorMix,
            Focus::Phantom,
            Focus::Lock,
            Focus::Mode, // wrap
        ];
        let mut app = App {
            active_tab: Tab::Main,
            focus: Focus::Mode,
            ..App::default()
        };
        app.device_state.mode = InputMode::Manual;

        for expected in &forward[1..] {
            app.focus_next();
            assert_eq!(app.focus, *expected);
        }

        // Backward from Mode wraps to Lock
        app.focus = Focus::Mode;
        app.focus_prev();
        assert_eq!(app.focus, Focus::Lock);
    }

    #[test]
    fn main_tab_auto_mode_focus_cycles_forward_and_back() {
        // Auto: Mode → Mute → AutoPosition → AutoTone → AutoGain → MonitorMix → Phantom → Lock → Mode
        let forward = [
            Focus::Mode,
            Focus::Mute,
            Focus::AutoPosition,
            Focus::AutoTone,
            Focus::AutoGain,
            Focus::MonitorMix,
            Focus::Phantom,
            Focus::Lock,
            Focus::Mode, // wrap
        ];
        let mut app = App {
            active_tab: Tab::Main,
            focus: Focus::Mode,
            ..App::default()
        };
        app.device_state.mode = InputMode::Auto;

        for expected in &forward[1..] {
            app.focus_next();
            assert_eq!(app.focus, *expected);
        }

        // Backward from Mode wraps to Lock
        app.focus = Focus::Mode;
        app.focus_prev();
        assert_eq!(app.focus, Focus::Lock);
    }

    #[test]
    fn mv6_main_tab_manual_mode_focus_cycles_forward_and_back() {
        // MV6 Manual: Mode → Mute → Gain → GainLock → GainCheck → MonitorMix → PlaybackMix → Mode
        let forward = [
            Focus::Mode,
            Focus::Mute,
            Focus::Gain,
            Focus::GainLock,
            Focus::GainCheck,
            Focus::MonitorMix,
            Focus::PlaybackMix,
            Focus::Mode, // wrap
        ];
        let mut app = App {
            device_model: DeviceModel::Mv6,
            active_tab: Tab::Main,
            focus: Focus::Mode,
            ..App::default()
        };
        app.device_state.mode = InputMode::Manual;

        for expected in &forward[1..] {
            app.focus_next();
            assert_eq!(app.focus, *expected, "focus_next: expected {expected:?}");
        }

        // Backward from Mode wraps to PlaybackMix, then MonitorMix, GainCheck, GainLock
        app.focus = Focus::Mode;
        app.focus_prev();
        assert_eq!(app.focus, Focus::PlaybackMix);
        app.focus_prev();
        assert_eq!(app.focus, Focus::MonitorMix);
        app.focus_prev();
        assert_eq!(app.focus, Focus::GainCheck);
        app.focus_prev();
        assert_eq!(app.focus, Focus::GainLock);
    }

    #[test]
    fn mv6_main_tab_auto_mode_focus_cycles_forward_and_back() {
        // MV6 Auto: Mode → Mute → MonitorMix → PlaybackMix → Mode
        let mut app = App {
            device_model: DeviceModel::Mv6,
            active_tab: Tab::Main,
            focus: Focus::Mode,
            ..App::default()
        };
        app.device_state.mode = InputMode::Auto;

        app.focus_next();
        assert_eq!(app.focus, Focus::Mute);
        app.focus_next();
        assert_eq!(app.focus, Focus::MonitorMix);
        app.focus_next();
        assert_eq!(app.focus, Focus::PlaybackMix);
        app.focus_next();
        assert_eq!(app.focus, Focus::Mode); // wrap

        // Backward from Mode wraps to PlaybackMix, then MonitorMix
        app.focus_prev();
        assert_eq!(app.focus, Focus::PlaybackMix);
        app.focus_prev();
        assert_eq!(app.focus, Focus::MonitorMix);
        app.focus_prev();
        assert_eq!(app.focus, Focus::Mute);
    }

    #[test]
    fn mv6_gen2_auto_mode_focus_visits_its_auto_level_controls() {
        // MV6 Gen 2 Auto: Mode → Mute → Target Level → Adaptation Rate → MonitorMix
        // → PlaybackMix
        let mut app = App {
            device_model: DeviceModel::Mv6Gen2,
            active_tab: Tab::Main,
            focus: Focus::Mode,
            ..App::default()
        };
        app.device_state.mode = InputMode::Auto;
        let order = [
            Focus::Mute,
            Focus::AutoGain,
            Focus::AdaptationRate,
            Focus::MonitorMix,
            Focus::PlaybackMix,
            Focus::MicPreset,
            Focus::Mode,
        ];
        for expected in order {
            app.focus_next();
            assert_eq!(app.focus, expected);
        }
        for expected in order.iter().rev().skip(1) {
            app.focus_prev();
            assert_eq!(app.focus, *expected);
        }

        // Manual matches the MV6 (no Auto Level controls) plus Mic Preset.
        app.device_state.mode = InputMode::Manual;
        app.focus = Focus::Mode;
        let order = [
            Focus::Mute,
            Focus::Gain,
            Focus::GainLock,
            Focus::GainCheck,
            Focus::MonitorMix,
            Focus::PlaybackMix,
            Focus::MicPreset,
            Focus::Mode,
        ];
        for expected in order {
            app.focus_next();
            assert_eq!(app.focus, expected);
        }
        app.focus_prev();
        app.focus_prev();
        assert_eq!(app.focus, Focus::PlaybackMix);
        assert!(matches!(
            app.adjust_focused(1),
            Some(DeviceAction::SetMv7PlaybackMix(1))
        ));
    }

    #[test]
    fn mv6_gen2_mic_preset_cycles_and_applies_its_settings() {
        let mut app = App {
            device_model: DeviceModel::Mv6Gen2,
            focus: Focus::MicPreset,
            ..App::default()
        };
        // Matching no preset, Enter starts at Speech.
        app.device_state.denoiser_enabled = false;
        app.device_state.mode = InputMode::Auto;
        let expected = [
            (MicPreset::Speech, InputMode::Auto, true, true),
            (MicPreset::Singing, InputMode::Manual, false, true),
            (MicPreset::Instrument, InputMode::Manual, false, false),
            (MicPreset::Speech, InputMode::Auto, true, true),
        ];
        for (preset, mode, denoiser, popper) in expected {
            assert!(
                matches!(app.toggle_focused(), Some(DeviceAction::SetMicPreset(p)) if p == preset)
            );
            let ds = &app.device_state;
            assert_eq!(
                (ds.mode, ds.denoiser_enabled, ds.popper_stopper_enabled),
                (mode, denoiser, popper)
            );
            assert_eq!(
                app.focus,
                Focus::MicPreset,
                "focus stays when the mode changes"
            );
        }
    }

    #[test]
    fn mv6_gen2_adaptation_rate_toggles_and_denoiser_level_adjusts() {
        let mut app = App {
            device_model: DeviceModel::Mv6Gen2,
            focus: Focus::AdaptationRate,
            ..App::default()
        };
        assert!(matches!(
            app.toggle_focused(),
            Some(DeviceAction::SetAdaptationRate(true))
        ));

        app.focus = Focus::Denoiser;
        app.device_state.denoiser_level = 100;
        assert!(app.adjust_focused(1).is_none());
        assert_eq!(app.device_state.denoiser_level, 100);
        app.device_state.denoiser_level = 1;
        assert!(app.adjust_focused(-1).is_none());
        assert_eq!(app.device_state.denoiser_level, 1);
        assert!(matches!(
            app.adjust_focused(1),
            Some(DeviceAction::SetDenoiserLevel(2))
        ));

        // The MV6 Denoiser has no level, so ←/→ does nothing there.
        app.device_model = DeviceModel::Mv6;
        assert!(app.adjust_focused(1).is_none());
    }

    #[test]
    fn mv6_gen2_eq_tab_switches_between_tone_slider_and_bands() {
        let mut app = App {
            device_model: DeviceModel::Mv6Gen2,
            ..App::default()
        };
        app.select_tab(Tab::Eq);
        assert_eq!(app.focus, Focus::ToneMode);
        assert!(!app.can_flatten_eq(), "Simple shows the Tone slider");

        // Simple: ToneMode ↔ Tone.
        app.focus_next();
        assert_eq!(app.focus, Focus::Tone);
        app.focus_next();
        assert_eq!(app.focus, Focus::ToneMode);

        // Enter switches to Advanced: ToneMode → band select → band gain.
        assert!(matches!(
            app.toggle_focused(),
            Some(DeviceAction::SetToneMode(true))
        ));
        assert!(app.can_flatten_eq());
        app.focus_next();
        assert_eq!(app.focus, Focus::EqBandSelect);
        app.focus_next();
        assert_eq!(app.focus, Focus::EqGain(0));
        // MOTIV steps the bands in 2 dB.
        assert!(matches!(
            app.adjust_focused(1),
            Some(DeviceAction::SetEqBandGain(0, 20))
        ));
        app.focus_prev();
        app.focus_prev();
        assert_eq!(app.focus, Focus::ToneMode);

        // A refresh that finds Simple while a band is focused re-picks focus.
        app.focus = Focus::EqGain(0);
        app.device_state.tone_advanced = false;
        app.settle_focus();
        assert_eq!(app.focus, Focus::ToneMode);
        assert!(!app.is_tab_locked(Tab::Eq));
    }

    #[test]
    fn dynamics_tab_focus_cycles_all_three_controls() {
        let mut app = App {
            active_tab: Tab::Dynamics,
            focus: Focus::Limiter,
            ..App::default()
        };

        app.focus_next();
        assert_eq!(app.focus, Focus::Compressor);
        app.focus_next();
        assert_eq!(app.focus, Focus::Hpf);
        app.focus_next();
        assert_eq!(app.focus, Focus::Limiter); // wrap

        // Backwards
        app.focus_prev();
        assert_eq!(app.focus, Focus::Hpf);
    }

    #[test]
    fn presets_tab_focus_cycles_through_name_and_actions_rows() {
        let mut app = App {
            active_tab: Tab::Presets,
            ..App::default()
        };

        // Walk forward through all slots: Name(0) → Actions(0) → Name(1) → ... → Actions(3) → Name(0)
        app.focus = Focus::PresetName(0);
        let expected_forward = [
            Focus::PresetActions(0),
            Focus::PresetName(1),
            Focus::PresetActions(1),
            Focus::PresetName(2),
            Focus::PresetActions(2),
            Focus::PresetName(3),
            Focus::PresetActions(3),
            Focus::PresetName(0), // wraps
        ];
        for expected in expected_forward {
            app.focus_next();
            assert_eq!(app.focus, expected, "focus_next mismatch");
        }

        // Walk backward: Actions(3) → Name(3) → Actions(2) → ... → Name(0) → Actions(3)
        app.focus = Focus::PresetActions(3);
        let expected_backward = [
            Focus::PresetName(3),
            Focus::PresetActions(2),
            Focus::PresetName(2),
            Focus::PresetActions(1),
            Focus::PresetName(1),
            Focus::PresetActions(0),
            Focus::PresetName(0),
            Focus::PresetActions(3), // wraps
        ];
        for expected in expected_backward {
            app.focus_prev();
            assert_eq!(app.focus, expected, "focus_prev mismatch");
        }
    }

    // ── adjust_focused ────────────────────────────────────────────────────────

    #[test]
    fn adjust_gain_steps_one_db_and_snaps_off_grid_values() {
        let mut app = App {
            focus: Focus::Gain,
            ..App::default()
        };
        // A device that reports a fractional gain lands back on the 1 dB grid.
        app.device_state.gain_tenths = 283;

        assert!(matches!(
            app.adjust_focused(1),
            Some(DeviceAction::SetGain(290))
        ));
        assert!(matches!(
            app.adjust_focused(1),
            Some(DeviceAction::SetGain(300))
        ));
        assert!(matches!(
            app.adjust_focused(-1),
            Some(DeviceAction::SetGain(290))
        ));
    }

    #[test]
    fn adjust_gain_on_mv7_uses_the_1_5_db_hardware_step() {
        let mut app = App {
            device_model: DeviceModel::Mv7,
            focus: Focus::Gain,
            ..App::default()
        };
        app.device_state.gain_tenths = 285;

        assert!(matches!(
            app.adjust_focused(1),
            Some(DeviceAction::SetGain(300))
        ));
        assert!(matches!(
            app.adjust_focused(-1),
            Some(DeviceAction::SetGain(285))
        ));
        app.device_state.gain_tenths = 355;
        assert!(matches!(
            app.adjust_focused(1),
            Some(DeviceAction::SetGain(360))
        ));
        assert!(app.adjust_focused(1).is_none());
        assert_eq!(app.device_state.gain_tenths, 360);
    }

    #[test]
    fn adjust_focused_returns_none_at_every_slider_floor_and_ceiling() {
        let all_models = [
            DeviceModel::Mvx2u,
            DeviceModel::Mvx2uGen2,
            DeviceModel::Mv6,
            DeviceModel::Mv6Gen2,
            DeviceModel::Mv7,
            DeviceModel::Mv7Plus,
        ];
        // Gain across all 6 models, plus offers() stays true at both ends.
        for model in all_models {
            let max = model.max_gain_tenths();
            let mut app = App {
                device_model: model,
                focus: Focus::Gain,
                ..App::default()
            };
            app.device_state.mode = InputMode::Manual;
            app.device_state.gain_tenths = 0;
            assert!(app.adjust_focused(-1).is_none(), "{model:?} gain floor");
            assert_eq!(app.device_state.gain_tenths, 0);
            assert!(
                app.offers(&DeviceAction::SetGain(0)),
                "{model:?} offers at floor"
            );
            assert!(app.adjust_focused(1).is_some(), "{model:?} gain off floor");

            app.device_state.gain_tenths = max;
            assert!(app.adjust_focused(1).is_none(), "{model:?} gain ceiling");
            assert_eq!(app.device_state.gain_tenths, max);
            assert!(
                app.offers(&DeviceAction::SetGain(max)),
                "{model:?} offers at ceiling"
            );
            assert!(
                app.adjust_focused(-1).is_some(),
                "{model:?} gain off ceiling"
            );
        }

        // MonitorMix, PlaybackMix, ReverbIntensity (0..=100), Denoiser (1..=100), Tone (-10..=10).
        let mut app = App {
            device_model: DeviceModel::Mv7Plus,
            ..App::default()
        };
        app.device_state.mode = InputMode::Manual;
        for (focus, set_val) in [
            (
                Focus::MonitorMix,
                (|s: &mut DeviceState, v: u8| s.monitor_mix = v) as fn(&mut DeviceState, u8),
            ),
            (Focus::PlaybackMix, |s, v| s.playback_mix = v),
            (Focus::ReverbIntensity, |s, v| s.reverb_intensity = v),
        ] {
            app.focus = focus;
            set_val(&mut app.device_state, 0);
            assert!(app.adjust_focused(-1).is_none(), "{focus:?} floor");
            assert!(app.adjust_focused(1).is_some(), "{focus:?} off floor");
            set_val(&mut app.device_state, 100);
            assert!(app.adjust_focused(1).is_none(), "{focus:?} ceiling");
            assert!(app.adjust_focused(-1).is_some(), "{focus:?} off ceiling");
        }

        app.device_model = DeviceModel::Mv6Gen2;
        app.focus = Focus::Denoiser;
        app.device_state.denoiser_level = 1;
        assert!(app.adjust_focused(-1).is_none());
        assert!(app.adjust_focused(1).is_some());
        app.device_state.denoiser_level = 100;
        assert!(app.adjust_focused(1).is_none());
        assert!(app.adjust_focused(-1).is_some());

        app.focus = Focus::Tone;
        app.device_state.tone = -10;
        assert!(app.adjust_focused(-1).is_none());
        assert!(app.adjust_focused(1).is_some());
        app.device_state.tone = 10;
        assert!(app.adjust_focused(1).is_none());
        assert!(app.adjust_focused(-1).is_some());

        // EQ bands across all models with 5-band EQ (-80..=60 tenths).
        for model in [
            DeviceModel::Mvx2u,
            DeviceModel::Mvx2uGen2,
            DeviceModel::Mv6Gen2,
        ] {
            let mut eq_app = App {
                device_model: model,
                active_tab: Tab::Eq,
                focus: Focus::EqGain(2),
                ..App::default()
            };
            eq_app.device_state.eq_bands[2].gain_db = -80;
            assert!(eq_app.adjust_focused(-1).is_none(), "{model:?} EQ floor");
            assert!(eq_app.adjust_focused(1).is_some(), "{model:?} EQ off floor");
            eq_app.device_state.eq_bands[2].gain_db = 60;
            assert!(eq_app.adjust_focused(1).is_none(), "{model:?} EQ ceiling");
            assert!(
                eq_app.adjust_focused(-1).is_some(),
                "{model:?} EQ off ceiling"
            );
        }

        // All 15 MV7+ LED RGB channels (0..=255).
        let mut led = App {
            device_model: DeviceModel::Mv7Plus,
            active_tab: Tab::Led,
            ..App::default()
        };
        let rgb_controls = [
            Focus::LedSolidR,
            Focus::LedSolidG,
            Focus::LedSolidB,
            Focus::LedPulsingR,
            Focus::LedPulsingG,
            Focus::LedPulsingB,
            Focus::LedLiveEdgeR,
            Focus::LedLiveEdgeG,
            Focus::LedLiveEdgeB,
            Focus::LedLiveMiddleR,
            Focus::LedLiveMiddleG,
            Focus::LedLiveMiddleB,
            Focus::LedLiveInteriorR,
            Focus::LedLiveInteriorG,
            Focus::LedLiveInteriorB,
        ];
        for focus in rgb_controls {
            led.focus = focus;
            led.device_state.led_solid_rgb = [0; 3];
            led.device_state.led_pulsing_rgb = [0; 3];
            led.device_state.led_live_edge_rgb = [0; 3];
            led.device_state.led_live_middle_rgb = [0; 3];
            led.device_state.led_live_interior_rgb = [0; 3];
            assert!(led.adjust_focused(-1).is_none(), "{focus:?} floor");
            assert!(led.adjust_focused(1).is_some(), "{focus:?} off floor");
            led.device_state.led_solid_rgb = [255; 3];
            led.device_state.led_pulsing_rgb = [255; 3];
            led.device_state.led_live_edge_rgb = [255; 3];
            led.device_state.led_live_middle_rgb = [255; 3];
            led.device_state.led_live_interior_rgb = [255; 3];
            assert!(led.adjust_focused(1).is_none(), "{focus:?} ceiling");
            assert!(led.adjust_focused(-1).is_some(), "{focus:?} off ceiling");
        }

        // While unread or shown disconnected, a press at a limit still returns
        // an action so `handle_key()` refuses it with a reason; demo mode still
        // returns None.
        let mut unread = App {
            device_model: DeviceModel::Mv6,
            focus: Focus::Gain,
            state_unread: true,
            ..App::default()
        };
        unread.device_state.gain_tenths = 360;
        assert!(matches!(
            unread.adjust_focused(1),
            Some(DeviceAction::SetGain(360))
        ));
        let mut lost = App {
            device_model: DeviceModel::Mv6,
            focus: Focus::MonitorMix,
            device_connected: false,
            ..App::default()
        };
        lost.device_state.monitor_mix = 0;
        assert!(matches!(
            lost.adjust_focused(-1),
            Some(DeviceAction::SetMonitorMix(0))
        ));
        lost.demo_mode = true;
        assert!(lost.adjust_focused(-1).is_none());
    }

    #[test]
    fn adjust_gain_while_gain_locked_refuses_with_reason() {
        for model in [
            DeviceModel::Mvx2uGen2,
            DeviceModel::Mv6,
            DeviceModel::Mv6Gen2,
        ] {
            let mut app = App {
                device_model: model,
                focus: Focus::Gain,
                ..App::default()
            };
            app.device_state.mode = InputMode::Manual;
            app.device_state.gain_tenths = 240;
            app.device_state.mv6_gain_locked = true;
            app.set_ok("Mute → OFF");

            for delta in [-1, 1] {
                assert!(app.adjust_focused(delta).is_none(), "{model:?}");
                assert_eq!(app.device_state.gain_tenths, 240, "{model:?}");
                assert!(app.status_is_error, "{model:?}");
                assert_eq!(
                    app.status_message, "Gain is locked — turn Gain Lock off first.",
                    "{model:?}"
                );
            }

            // Demo mode is not "disconnected", so it reports Gain Lock too.
            app.demo_mode = true;
            app.device_connected = false;
            app.set_ok("Mute → OFF");
            assert!(app.adjust_focused(1).is_none(), "{model:?} demo");
            assert!(app.status_is_error, "{model:?} demo");
            assert_eq!(
                app.status_message, "Gain is locked — turn Gain Lock off first.",
                "{model:?} demo"
            );

            // Disconnected and unread take priority over Gain Lock, as for any other write.
            app.demo_mode = false;
            assert!(app.adjust_focused(1).is_none(), "{model:?} disconnected");
            assert!(app.status_is_error, "{model:?} disconnected");
            assert_eq!(app.status_message, app.disconnected_refusal(), "{model:?}");

            app.device_connected = true;
            app.state_unread = true;
            assert!(app.adjust_focused(1).is_none(), "{model:?} unread");
            assert!(app.status_is_error, "{model:?} unread");
            assert_eq!(app.status_message, STATE_UNREAD_HINT, "{model:?}");
        }

        // Models without Gain Lock ignore a stale lock flag and still step Gain.
        for model in [DeviceModel::Mvx2u, DeviceModel::Mv7, DeviceModel::Mv7Plus] {
            let mut app = App {
                device_model: model,
                focus: Focus::Gain,
                ..App::default()
            };
            app.device_state.mode = InputMode::Manual;
            app.device_state.gain_tenths = 240;
            app.device_state.mv6_gain_locked = true;
            app.set_ok("Mute → OFF");

            assert!(matches!(
                app.adjust_focused(1),
                Some(DeviceAction::SetGain(_))
            ));
            assert!(!app.status_is_error, "{model:?}");
        }
    }

    #[test]
    fn adjust_monitor_mix_dispatches_set_monitor_mix_on_every_model() {
        for model in [
            DeviceModel::Mvx2u,
            DeviceModel::Mvx2uGen2,
            DeviceModel::Mv6,
            DeviceModel::Mv6Gen2,
            DeviceModel::Mv7,
            DeviceModel::Mv7Plus,
        ] {
            let mut app = App {
                device_model: model,
                focus: Focus::MonitorMix,
                ..App::default()
            };
            app.device_state.monitor_mix = 50;
            let action = app.adjust_focused(1);
            assert_eq!(app.device_state.monitor_mix, 51, "{model:?}");
            assert!(
                matches!(action, Some(DeviceAction::SetMonitorMix(51))),
                "{model:?}: {action:?}"
            );
        }
    }

    #[test]
    fn adjust_eq_band_select_cycles_through_five_bands() {
        let mut app = App {
            active_tab: Tab::Eq,
            focus: Focus::EqBandSelect,
            eq_selected_band: 4,
            ..App::default()
        };

        let action = app.adjust_focused(1);
        assert_eq!(
            app.eq_selected_band, 0,
            "band 4 forward should wrap to band 0"
        );
        assert!(
            action.is_none(),
            "band selection is UI-only, no DeviceAction expected"
        );
    }

    #[test]
    fn adjust_non_adjustable_focus_returns_none() {
        // Controls like Mode, Mute, Phantom, Lock are toggled, not adjusted.
        let mut app = App::default();
        for focus in [
            Focus::Mode,
            Focus::Mute,
            Focus::Phantom,
            Focus::Lock,
            Focus::GainLock,
            Focus::FactoryReset,
        ] {
            app.focus = focus;
            assert!(
                app.adjust_focused(1).is_none(),
                "{focus:?} should return None from adjust_focused"
            );
        }
    }

    // ── toggle_focused ────────────────────────────────────────────────────────

    #[test]
    fn toggle_mode_switches_state_and_moves_focus() {
        let mut app = App {
            focus: Focus::Mode,
            ..App::default()
        };
        app.device_state.mode = InputMode::Auto;

        // Auto → Manual: focus jumps to Gain
        let action = app.toggle_focused();
        assert_eq!(app.device_state.mode, InputMode::Manual);
        assert_eq!(app.focus, Focus::Gain, "Manual mode must focus Gain");
        assert!(matches!(
            action,
            Some(DeviceAction::SetMode(InputMode::Manual))
        ));

        // Re-focus Mode to toggle back
        app.focus = Focus::Mode;
        // Manual → Auto: focus jumps to AutoPosition
        let action = app.toggle_focused();
        assert_eq!(app.device_state.mode, InputMode::Auto);
        assert_eq!(
            app.focus,
            Focus::AutoPosition,
            "Auto mode must focus AutoPosition"
        );
        assert!(matches!(
            action,
            Some(DeviceAction::SetMode(InputMode::Auto))
        ));
    }

    #[test]
    fn toggle_non_toggleable_focus_returns_none() {
        let mut app = App::default();
        for focus in [
            Focus::Gain,
            Focus::MonitorMix,
            Focus::EqBandSelect,
            Focus::FactoryReset,
            // PresetName: editing is handled in handle_key, not toggle_focused
            Focus::PresetName(0),
            // PresetActions with empty slot: no preset to load
            Focus::PresetActions(0),
        ] {
            app.focus = focus;
            assert!(
                app.toggle_focused().is_none(),
                "{focus:?} should return None from toggle_focused"
            );
        }
    }

    #[test]
    fn mv6_dynamics_tab_focus_cycles_all_four_controls() {
        let mut app = App {
            device_model: DeviceModel::Mv6,
            active_tab: Tab::Dynamics,
            focus: Focus::Denoiser,
            ..App::default()
        };

        // Forward: Denoiser → PopperStopper → MuteBtnDisable → Hpf → Denoiser
        app.focus_next();
        assert_eq!(app.focus, Focus::PopperStopper);
        app.focus_next();
        assert_eq!(app.focus, Focus::MuteBtnDisable);
        app.focus_next();
        assert_eq!(app.focus, Focus::Hpf);
        app.focus_next();
        assert_eq!(app.focus, Focus::Denoiser); // wrap

        // Backward: Denoiser → Hpf → MuteBtnDisable → PopperStopper → Denoiser
        app.focus_prev();
        assert_eq!(app.focus, Focus::Hpf);
        app.focus_prev();
        assert_eq!(app.focus, Focus::MuteBtnDisable);
        app.focus_prev();
        assert_eq!(app.focus, Focus::PopperStopper);
        app.focus_prev();
        assert_eq!(app.focus, Focus::Denoiser); // wrap
    }

    /// Gen 2 Manual shows all five controls. The order must match the card order
    /// in `draw_dynamics_tab()`.
    #[test]
    fn gen2_dynamics_tab_manual_focus_cycles_all_five_controls() {
        let mut app = App {
            device_model: DeviceModel::Mvx2uGen2,
            active_tab: Tab::Dynamics,
            focus: Focus::Limiter,
            ..App::default()
        };
        app.device_state.mode = InputMode::Manual;

        // Forward: Limiter → Compressor → Denoiser → PopperStopper → Hpf → wrap
        for expected in [
            Focus::Compressor,
            Focus::Denoiser,
            Focus::PopperStopper,
            Focus::Hpf,
            Focus::Limiter,
        ] {
            app.focus_next();
            assert_eq!(app.focus, expected, "focus_next: expected {expected:?}");
        }

        // Backward over the same cycle
        for expected in [
            Focus::Hpf,
            Focus::PopperStopper,
            Focus::Denoiser,
            Focus::Compressor,
            Focus::Limiter,
        ] {
            app.focus_prev();
            assert_eq!(app.focus, expected, "focus_prev: expected {expected:?}");
        }
    }

    /// Gen 2 Auto hides Limiter and Compressor, so focus must skip them entirely
    /// rather than land on a control the tab does not draw.
    #[test]
    fn gen2_dynamics_tab_auto_focus_skips_limiter_and_compressor() {
        let mut app = App {
            device_model: DeviceModel::Mvx2uGen2,
            active_tab: Tab::Dynamics,
            focus: Focus::Denoiser,
            ..App::default()
        };
        app.device_state.mode = InputMode::Auto;

        for expected in [Focus::PopperStopper, Focus::Hpf, Focus::Denoiser] {
            app.focus_next();
            assert_eq!(app.focus, expected, "focus_next: expected {expected:?}");
            assert_ne!(app.focus, Focus::Limiter);
            assert_ne!(app.focus, Focus::Compressor);
        }

        for expected in [Focus::Hpf, Focus::PopperStopper, Focus::Denoiser] {
            app.focus_prev();
            assert_eq!(app.focus, expected, "focus_prev: expected {expected:?}");
        }
    }

    /// MV7+ shows all six controls. The order must match the card order in
    /// `draw_dynamics_tab()`.
    #[test]
    fn mv7plus_dynamics_tab_focus_cycles_all_six_controls() {
        let mut app = App {
            device_model: DeviceModel::Mv7Plus,
            active_tab: Tab::Dynamics,
            focus: Focus::Limiter,
            ..App::default()
        };

        for expected in [
            Focus::Compressor,
            Focus::Denoiser,
            Focus::PopperStopper,
            Focus::MuteBtnDisable,
            Focus::Hpf,
            Focus::Limiter,
        ] {
            app.focus_next();
            assert_eq!(app.focus, expected, "focus_next: expected {expected:?}");
        }

        for expected in [
            Focus::Hpf,
            Focus::MuteBtnDisable,
            Focus::PopperStopper,
            Focus::Denoiser,
            Focus::Compressor,
            Focus::Limiter,
        ] {
            app.focus_prev();
            assert_eq!(app.focus, expected, "focus_prev: expected {expected:?}");
        }
    }

    // ── MV7 ───────────────────────────────────────────────────────────────────

    fn mv7_app(mode: InputMode) -> App {
        let mut app = App {
            device_model: DeviceModel::Mv7,
            ..App::default()
        };
        app.device_state.mode = mode;
        app
    }

    fn assert_focus_cycle(app: &mut App, cycle: &[Focus]) {
        app.focus = cycle[0];
        for expected in &cycle[1..] {
            app.focus_next();
            assert_eq!(app.focus, *expected, "focus_next");
        }
        for expected in cycle[..cycle.len() - 1].iter().rev() {
            app.focus_prev();
            assert_eq!(app.focus, *expected, "focus_prev");
        }
    }

    /// The Level meter is a stop between the gain controls and Monitor Mix in
    /// Manual on every model, and Enter on it starts a gain check, sending
    /// nothing. In Auto it isn't a stop.
    #[test]
    fn the_level_meter_is_a_focus_stop_in_manual_only() {
        for model in [
            DeviceModel::Mvx2u,
            DeviceModel::Mvx2uGen2,
            DeviceModel::Mv6,
            DeviceModel::Mv6Gen2,
            DeviceModel::Mv7,
            DeviceModel::Mv7Plus,
        ] {
            let before = if model.has_gain_lock() {
                Focus::GainLock
            } else {
                Focus::Gain
            };
            let mut app = App {
                device_model: model,
                active_tab: Tab::Main,
                focus: before,
                ..App::default()
            };
            app.device_state.mode = InputMode::Manual;
            app.focus_next();
            assert_eq!(app.focus, Focus::GainCheck, "{model:?}");
            assert!(app.toggle_focused().is_none(), "{model:?}");
            assert!(app.gain_check_listening().is_some(), "{model:?}");
            app.focus_next();
            assert_eq!(app.focus, Focus::MonitorMix, "{model:?}");
            app.focus_prev();
            app.focus_prev();
            assert_eq!(app.focus, before, "{model:?}");

            app.device_state.mode = InputMode::Auto;
            app.focus = Focus::Mode;
            for _ in 0..12 {
                app.focus_next();
                assert_ne!(app.focus, Focus::GainCheck, "{model:?} Auto");
            }
        }
    }

    /// A stopped check says so after an error already shown, never over it,
    /// and a result closes once its "Now" gain is no longer known.
    #[test]
    fn a_gain_check_stop_keeps_the_error_that_explains_it() {
        let mut app = App::default();
        app.device_state.mode = InputMode::Manual;
        app.toggle_gain_check();
        app.device_state.muted = true;
        app.set_err("Device error: timed out.");
        app.sample_gain_check(Instant::now());
        assert!(app.gain_check.is_none());
        assert!(app.status_is_error);
        assert_eq!(
            app.status_message,
            "Device error: timed out. Gain check stopped: the mic is muted."
        );

        app.device_state.muted = false;
        app.toggle_gain_check();
        app.device_state.mode = InputMode::Auto;
        app.state_unread = true;
        app.set_err(STATE_UNREAD_HINT);
        app.sample_gain_check(Instant::now());
        assert!(app.status_is_error);
        assert_eq!(
            app.status_message,
            format!("{STATE_UNREAD_HINT} Gain check stopped.")
        );

        app.state_unread = false;
        app.device_state.mode = InputMode::Manual;
        app.gain_check = Some(GainCheck::Done(crate::gain_check::Outcome {
            loudest_x10: Some(-180),
            advice: crate::gain_check::Advice::Change(300),
            own_input: true,
        }));
        app.set_ok("Gain → 24 dB");
        app.device_connected = false;
        app.sample_gain_check(Instant::now());
        assert!(
            app.gain_check.is_none(),
            "a result closes when disconnected"
        );
        assert_eq!(
            app.status_message, "Gain → 24 dB",
            "a closed result says nothing"
        );
    }

    /// A check that would hear nothing useful is refused with the reason.
    #[test]
    fn a_gain_check_is_refused_when_it_would_hear_nothing() {
        let mut app = App::default();
        app.device_state.mode = InputMode::Manual;
        app.meter_unavailable = true;
        app.toggle_gain_check();
        assert!(app.gain_check.is_none());
        assert!(app.status_is_error && app.status_message.contains("level meter"));
        app.meter_unavailable = false;
        app.device_state.muted = true;
        app.toggle_gain_check();
        assert!(app.gain_check.is_none());
        assert_eq!(app.status_message, "Gain check needs the mic unmuted.");
        app.device_state.muted = false;
        app.toggle_gain_check();
        assert!(app.gain_check_listening().is_some());
    }

    /// Peaks arriving anywhere in the 500 ms settle period — including 200–499 ms,
    /// which are still alive in the 0.3 s short window at t = 500 ms — must not
    /// be counted, both on start and after a gain-change restart.
    #[test]
    fn gain_check_ignores_peaks_during_full_settle_window() {
        use std::time::Duration;

        let mut app = App::default();
        app.device_state.mode = InputMode::Manual;
        app.device_state.gain_tenths = 240;
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);

        app.toggle_gain_check();
        app.sample_gain_check(start);
        {
            let mut window = app.peak_window.lock().expect("lock peak_window");
            window.push(at(400), 0);
            window.push(at(499), -10);
        }
        app.sample_gain_check(at(500));
        assert_eq!(
            app.gain_check_listening().and_then(|l| l.loudest_x10),
            None,
            "peaks before SETTLE must not leak through PeakWindow::short"
        );
        {
            let mut window = app.peak_window.lock().expect("lock peak_window");
            window.push(at(500), -224);
        }
        app.sample_gain_check(at(600));
        assert_eq!(
            app.gain_check_listening().and_then(|l| l.loudest_x10),
            Some(-224)
        );

        // Changing gain restarts the check with a fresh 500 ms settle window.
        app.device_state.gain_tenths = 250;
        app.sample_gain_check(at(1_000));
        {
            let mut window = app.peak_window.lock().expect("lock peak_window");
            window.push(at(1_400), 0);
        }
        app.sample_gain_check(at(1_500));
        assert_eq!(
            app.gain_check_listening().and_then(|l| l.loudest_x10),
            None,
            "peaks during the restart settle window must also be excluded"
        );
    }

    #[test]
    fn mv7_main_manual_focus_cycle() {
        let mut app = mv7_app(InputMode::Manual);
        app.active_tab = Tab::Main;
        assert_focus_cycle(
            &mut app,
            &[
                Focus::Mode,
                Focus::Mute,
                Focus::Gain,
                Focus::GainCheck,
                Focus::MonitorMix,
                Focus::Lock,
                Focus::Mode,
            ],
        );
    }

    #[test]
    fn mv7_main_auto_focus_cycle() {
        let mut app = mv7_app(InputMode::Auto);
        app.active_tab = Tab::Main;
        assert_focus_cycle(
            &mut app,
            &[
                Focus::Mode,
                Focus::Mute,
                Focus::AutoPosition,
                Focus::AutoTone,
                Focus::MonitorMix,
                Focus::Lock,
                Focus::Mode,
            ],
        );
    }

    #[test]
    fn mv7_led_focus_cycle() {
        let mut app = mv7_app(InputMode::Manual);
        app.active_tab = Tab::Led;
        assert_focus_cycle(
            &mut app,
            &[
                Focus::LedLiveMeter,
                Focus::LedNightMode,
                Focus::LedLiveMeter,
            ],
        );
    }

    #[test]
    fn mv7_tabs_hide_reverb_and_show_led() {
        let app = mv7_app(InputMode::Manual);
        assert!(app.is_tab_hidden(Tab::Reverb));
        assert!(!app.is_tab_hidden(Tab::Led));
        for tab in [
            Tab::Main,
            Tab::Eq,
            Tab::Dynamics,
            Tab::Led,
            Tab::Presets,
            Tab::Info,
        ] {
            assert!(!app.is_tab_locked(tab), "{tab:?} must be open in Manual");
        }
    }

    #[test]
    fn factory_reset_only_on_captured_models() {
        for (model, supported) in [
            (DeviceModel::Mvx2u, false),
            (DeviceModel::Mvx2uGen2, true),
            (DeviceModel::Mv6, false),
            (DeviceModel::Mv6Gen2, true),
            (DeviceModel::Mv7, false),
            (DeviceModel::Mv7Plus, true),
        ] {
            let app = App {
                device_model: model,
                ..App::default()
            };
            assert_eq!(app.supports_factory_reset(), supported, "{model:?}");
        }
    }

    #[test]
    fn mv7_switching_to_auto_focuses_mic_position() {
        let mut app = mv7_app(InputMode::Manual);
        app.focus = Focus::Mode;
        assert!(matches!(
            app.toggle_focused(),
            Some(DeviceAction::SetMode(InputMode::Auto))
        ));
        assert_eq!(app.focus, Focus::AutoPosition);
    }

    /// Every model focuses Gain on switching to Manual; the MV7+ used to jump to
    /// Mute. A switch to an Auto Level with no rows of its own keeps focus on
    /// Mode: on Mute, a second Enter meant to switch back unmuted the mic.
    #[test]
    fn mode_toggle_focuses_gain_in_manual_and_never_mute() {
        for model in [
            DeviceModel::Mvx2uGen2,
            DeviceModel::Mv6,
            DeviceModel::Mv7Plus,
        ] {
            let mut app = App {
                device_model: model,
                focus: Focus::Mode,
                ..App::default()
            };
            app.toggle_focused();
            assert_eq!(app.device_state.mode, InputMode::Manual, "{model:?}");
            assert_eq!(app.focus, Focus::Gain, "{model:?}");

            app.device_state.muted = true;
            app.focus = Focus::Mode;
            assert!(matches!(
                app.toggle_focused(),
                Some(DeviceAction::SetMode(InputMode::Auto))
            ));
            assert_eq!(app.focus, Focus::Mode, "{model:?}");
            assert!(
                matches!(
                    app.toggle_focused(),
                    Some(DeviceAction::SetMode(InputMode::Manual))
                ),
                "{model:?}: the second Enter switches back"
            );
            assert!(app.device_state.muted, "{model:?}");
        }
    }

    /// A refresh that finds a Gen 1 in Auto must not leave the EQ tab's
    /// controls live behind its lock notice.
    #[test]
    fn settle_focus_leaves_a_tab_that_became_locked() {
        let mut app = App {
            active_tab: Tab::Eq,
            focus: Focus::EqGain(0),
            device_state: DeviceState {
                mode: InputMode::Auto,
                ..DeviceState::default()
            },
            ..App::default()
        };
        app.settle_focus();
        assert_eq!(app.active_tab, Tab::Main);
        assert_eq!(app.focus, Focus::Mode);
        assert!(app.adjust_focused(1).is_none());
    }

    /// Gain is hidden in Auto, so focus must not stay on it for ←/→ to adjust.
    #[test]
    fn settle_focus_repicks_focus_when_the_mode_changed_under_it() {
        let mut app = App {
            device_model: DeviceModel::Mvx2uGen2,
            focus: Focus::Gain,
            device_state: DeviceState {
                mode: InputMode::Auto,
                ..DeviceState::default()
            },
            ..App::default()
        };
        app.settle_focus();
        assert_eq!(app.active_tab, Tab::Main);
        assert_eq!(app.focus, Focus::Mode);
    }

    #[test]
    fn settle_focus_keeps_focus_when_nothing_changed_or_on_presets() {
        let mut app = App {
            device_model: DeviceModel::Mvx2uGen2,
            focus: Focus::MonitorMix,
            device_state: DeviceState {
                mode: InputMode::Manual,
                ..DeviceState::default()
            },
            ..App::default()
        };
        app.settle_focus();
        assert_eq!(app.focus, Focus::MonitorMix);

        app.active_tab = Tab::Presets;
        app.focus = Focus::PresetActions(2);
        app.device_state.mode = InputMode::Auto;
        app.settle_focus();
        assert_eq!(app.focus, Focus::PresetActions(2));
    }

    /// A refresh on the MV7+ LED tab can hide the Custom RGB sliders (Pulsing
    /// theme is write-only and defaults to Shure, or behavior/theme changed
    /// elsewhere). Focus must move onto a visible control so ←/→ cannot write
    /// to a hidden slider, while controls that stay visible keep focus.
    #[test]
    fn settle_focus_moves_off_hidden_led_rgb_sliders() {
        let mut app = App {
            device_model: DeviceModel::Mv7Plus,
            active_tab: Tab::Led,
            focus: Focus::LedPulsingR,
            device_state: DeviceState {
                led_behavior: LedBehavior::Pulsing,
                led_pulsing_theme: LedPulsingTheme::Shure,
                ..DeviceState::default()
            },
            ..App::default()
        };
        app.settle_focus();
        assert_eq!(app.focus, Focus::LedBehavior);
        assert!(app.adjust_focused(1).is_none());

        // Solid Custom slider hidden when theme reads back as Shure.
        app.device_state.led_behavior = LedBehavior::Solid;
        app.device_state.led_solid_theme = LedSolidTheme::Shure;
        app.focus = Focus::LedSolidG;
        app.settle_focus();
        assert_eq!(app.focus, Focus::LedBehavior);

        // Solid Custom slider hidden when behavior changed to Live (even Custom).
        app.device_state.led_behavior = LedBehavior::Live;
        app.device_state.led_live_theme = LedLiveTheme::Custom;
        app.focus = Focus::LedSolidR;
        app.settle_focus();
        assert_eq!(app.focus, Focus::LedBehavior);

        // Live Custom slider hidden when theme changed away from Custom.
        app.device_state.led_live_theme = LedLiveTheme::Default;
        app.focus = Focus::LedLiveInteriorB;
        app.settle_focus();
        assert_eq!(app.focus, Focus::LedBehavior);

        // A slider that is still shown keeps focus.
        app.device_state.led_behavior = LedBehavior::Solid;
        app.device_state.led_solid_theme = LedSolidTheme::Custom;
        app.focus = Focus::LedSolidB;
        app.settle_focus();
        assert_eq!(app.focus, Focus::LedSolidB);

        // Theme itself is always visible and keeps focus.
        app.device_state.led_solid_theme = LedSolidTheme::Shure;
        app.focus = Focus::LedTheme;
        app.settle_focus();
        assert_eq!(app.focus, Focus::LedTheme);
    }

    #[test]
    fn eq_gain_adjust_lands_back_on_the_gen1_grid() {
        let mut app = App {
            active_tab: Tab::Eq,
            focus: Focus::EqGain(0),
            ..App::default()
        };
        app.device_state.eq_bands[0].gain_db = 15; // 1.5 dB, from a Gen 2 preset
        assert!(matches!(
            app.adjust_focused(1),
            Some(DeviceAction::SetEqBandGain(0, 40))
        ));
        app.device_state.eq_bands[0].gain_db = 15;
        assert!(matches!(
            app.adjust_focused(-1),
            Some(DeviceAction::SetEqBandGain(0, 0))
        ));
    }

    #[test]
    fn offers_only_what_a_control_on_screen_sends() {
        let app = |model, mode| App {
            device_model: model,
            device_state: DeviceState {
                mode,
                ..DeviceState::default()
            },
            ..App::default()
        };
        for model in [
            DeviceModel::Mvx2u,
            DeviceModel::Mvx2uGen2,
            DeviceModel::Mv6,
            DeviceModel::Mv6Gen2,
            DeviceModel::Mv7,
            DeviceModel::Mv7Plus,
        ] {
            let manual = app(model, InputMode::Manual);
            assert_eq!(
                manual.offers(&DeviceAction::SetPhantom(true)),
                model.has_phantom_power(),
                "{model:?}"
            );
            assert!(manual.offers(&DeviceAction::SetGain(0)), "{model:?}");
            assert!(!app(model, InputMode::Auto).offers(&DeviceAction::SetGain(0)));
            assert_eq!(
                manual.offers(&DeviceAction::RenameDevice("x".into())),
                model.has_device_rename()
            );
            assert_eq!(
                manual.offers(&DeviceAction::FactoryReset),
                manual.supports_factory_reset()
            );
            assert!(!manual.offers(&DeviceAction::Reconnect));
        }

        let mut locked = app(DeviceModel::Mv6Gen2, InputMode::Manual);
        locked.device_state.mv6_gain_locked = true;
        assert!(!locked.offers(&DeviceAction::SetGain(0)));

        // EQ and Dynamics are locked in Auto on the Gen 1.
        let gen1 = app(DeviceModel::Mvx2u, InputMode::Auto);
        assert!(!gen1.offers(&DeviceAction::SetLimiter(true)));
        assert!(!gen1.offers(&DeviceAction::FlattenEq));
        assert!(app(DeviceModel::Mvx2u, InputMode::Manual).offers(&DeviceAction::FlattenEq));

        // Not an unread Playback Level (MV6): its field holds a default.
        let mut mv6 = app(DeviceModel::Mv6, InputMode::Manual);
        let playback = DeviceAction::SetMv7PlaybackMix(50);
        assert!(mv6.offers(&playback));
        mv6.unread_gets = vec![crate::protocol::cmd_get_mv7_playback_mix(0)];
        assert!(!mv6.offers(&playback));

        // A color only under its behavior's Custom theme.
        let mut leds = app(DeviceModel::Mv7Plus, InputMode::Manual);
        let solid_red = DeviceAction::SetMv7LedSolidRgb([255, 0, 0]);
        assert!(!leds.offers(&solid_red));
        leds.device_state.led_behavior = LedBehavior::Solid;
        leds.device_state.led_solid_theme = LedSolidTheme::Custom;
        assert!(leds.offers(&solid_red));
        assert!(!leds.offers(&DeviceAction::SetMv7LedLiveTheme(LedLiveTheme::Space)));
    }
}
