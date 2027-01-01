//! Real-time input level metering via cpal.
//!
//! Opens the connected device's own input, or the system default input when
//! that can't be told apart (`start_meter()`), and measures sample-peak dBFS
//! on a background thread. Results reach the render thread through
//! `peak_window: Arc<Mutex<PeakWindow>>`, a pair of rolling time windows
//! (short: 0.3 s, long: 3.0 s). The audio thread pushes every callback's peak
//! into both windows; the render thread reads the rolling maxima to drive the
//! bar and the peak-hold readout. Readings expire with their window, so a
//! stalled or failed stream drops to "no data" instead of freezing.
//!
//! On Linux the device's input is found through PipeWire or PulseAudio, which
//! share it with every other app. Never through ALSA's own devices: those
//! open the hardware itself (`hw:`, `plughw:`), which can keep PipeWire, and
//! every app recording through it, off the mic until shurectl exits. On plain
//! ALSA the meter keeps to the default input.
//!
//! The sentinel value `METER_SILENT` (`i32::MIN`) means no audio data has
//! arrived recently, or the stream could not be opened.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, FromSample, SizedSample, Stream, StreamConfig};

/// Sentinel meaning no data is available.
pub const METER_SILENT: i32 = i32::MIN;

/// Minimum dBFS we display (-60 dB floor).
pub const METER_FLOOR_DB: f32 = -60.0;

/// Highest dBFS a reading can hold. A float stream may go past full scale,
/// but an infinite sample from a broken host would overflow the gain check's
/// arithmetic (`gain_check::advise()`).
pub const METER_CEILING_DB: f32 = 20.0;

// ── Rolling peak window ───────────────────────────────────────────────────────

/// A rolling time-window that tracks the maximum dBFS value seen within the
/// last `keep_secs` seconds.
///
/// Values are stored as `peak_dbfs * 10` and timestamped with
/// `std::time::Instant`. Old entries are evicted on every `push` and ignored
/// by `max`, so the window empties once pushes stop.
pub struct RollingWindow {
    /// How many seconds of history to keep.
    keep_secs: f32,
    /// Timestamped samples, oldest first.
    samples: VecDeque<(Instant, i32)>,
}

impl RollingWindow {
    pub fn new(keep_secs: f32) -> Self {
        Self {
            keep_secs,
            samples: VecDeque::new(),
        }
    }

    /// Push a new sample and evict all entries older than `keep_secs`.
    pub fn push(&mut self, now: Instant, value: i32) {
        self.samples.push_back((now, value));

        let threshold_secs = self.keep_secs;
        while let Some(&(ts, _)) = self.samples.front() {
            if now.duration_since(ts).as_secs_f32() > threshold_secs {
                self.samples.pop_front();
            } else {
                break;
            }
        }
    }

    /// The maximum value pushed within `keep_secs` of `now`, or `None` if none.
    pub fn max(&self, now: Instant) -> Option<i32> {
        self.max_filtered(now, None)
    }

    /// The maximum value pushed at or after `since` and within `keep_secs` of
    /// `now`, or `None` if none.
    pub fn max_since(&self, now: Instant, since: Instant) -> Option<i32> {
        self.max_filtered(now, Some(since))
    }

    fn max_filtered(&self, now: Instant, since: Option<Instant>) -> Option<i32> {
        self.samples
            .iter()
            .filter(|&&(ts, _)| {
                since.is_none_or(|from| ts >= from)
                    && now.saturating_duration_since(ts).as_secs_f32() <= self.keep_secs
            })
            .map(|&(_, v)| v)
            .max()
    }
}

/// A pair of rolling windows shared between the audio thread and render thread.
///
/// * `short` — 0.3 s: drives the instantaneous bar height displayed in the gauge.
/// * `long`  — 3.0 s: drives the peak-hold readout (`pk -8.1`) beside the bar.
pub struct PeakWindow {
    pub short: RollingWindow,
    pub long: RollingWindow,
}

impl PeakWindow {
    pub fn new() -> Self {
        Self {
            short: RollingWindow::new(0.3),
            long: RollingWindow::new(3.0),
        }
    }

    /// Push a new value into both windows simultaneously.
    pub fn push(&mut self, now: Instant, value: i32) {
        self.short.push(now, value);
        self.long.push(now, value);
    }
}

impl Default for PeakWindow {
    fn default() -> Self {
        Self::new()
    }
}

// ── MeterStatus ───────────────────────────────────────────────────────────────

/// What `start_meter()` returns: the running stream, or why it couldn't start.
enum MeterStatus {
    /// Stream is running on this input; reads come via the shared `PeakWindow`.
    Running(Stream, MeterInput),
    /// cpal could not open a capture stream; message is shown in the UI.
    Failed(String),
}

/// Which input the meter listens to.
#[derive(Debug, Clone, PartialEq)]
pub enum MeterInput {
    /// The connected device's own input, by the name the system gives it.
    Device(String),
    /// The system default input, because the device's own wasn't found.
    Default,
}

/// What identifies the connected device among the system's inputs.
#[derive(Debug, Default)]
struct InputTarget<'a> {
    /// The USB serial number. PipeWire and PulseAudio put it in the input's
    /// ID (seen 2026-10-31 on the MVX2U Gen 2 under PipeWire).
    pub usb_serial: Option<&'a str>,
    /// The USB product string, for systems whose input names hold it
    /// (macOS and Windows; unconfirmed).
    pub product: Option<&'a str>,
}

/// Squashed serials shorter than this could match by chance.
const MIN_SERIAL_LEN: usize = 6;

/// Callback period asked of PipeWire and PulseAudio. Left to choose, they
/// called back about every 300 ms (MVX2U Gen 2 under PipeWire, 2026-10-31),
/// as long as the meter's whole 0.3 s bar window.
const PULSE_CALLBACK_HZ: u32 = 50;

// ── Meter ─────────────────────────────────────────────────────────────────────

/// How long a start may take before `Meter::poll()` says it is stalled.
const START_STALLED: Duration = Duration::from_secs(3);

/// How long a new start waits for the `Meter` before it to let go of its input.
const STOP_WAIT: Duration = Duration::from_millis(500);

/// The level meter on a thread of its own, which opens the stream and keeps
/// it until this is dropped. cpal's PulseAudio host waits without a timeout
/// for an input's first audio (`play()`, read in 0.18.2), so an input that
/// is listed but sends none would freeze the TUI. Such a thread is left behind
/// until audio comes or shurectl exits.
pub struct Meter {
    /// How the start went, sent once.
    started: mpsc::Receiver<Result<MeterInput, String>>,
    /// Dropped with this, which tells the thread to stop the stream.
    _stop: mpsc::Sender<()>,
    /// Disconnected once the thread has stopped its stream and ended.
    ended: mpsc::Receiver<()>,
    /// When the start began; `None` once its outcome or stall was reported.
    begun: Option<Instant>,
}

/// News from `Meter::poll()`, each reported once.
#[derive(Debug, PartialEq)]
pub enum MeterNews {
    Started(MeterInput),
    Failed(String),
    /// No answer for `START_STALLED`. It can still start later.
    Stalled,
}

impl Meter {
    /// Start the meter on the input `start_meter()` picks for this device, once
    /// `previous` has stopped: plain ALSA may let only one open an input.
    pub fn spawn(
        previous: Option<Self>,
        peak_window: Arc<Mutex<PeakWindow>>,
        usb_serial: Option<String>,
        product: Option<String>,
    ) -> Self {
        Self::spawn_with(previous, move || {
            let target = InputTarget {
                usb_serial: usb_serial.as_deref(),
                product: product.as_deref(),
            };
            start_meter(peak_window, &target)
        })
    }

    fn spawn_with(
        previous: Option<Self>,
        start: impl FnOnce() -> MeterStatus + Send + 'static,
    ) -> Self {
        // Drops its `_stop`.
        let previous = previous.map(|meter| meter.ended);
        let (started_tx, started) = mpsc::channel();
        let (stop, stopped) = mpsc::channel();
        let (ended_tx, ended) = mpsc::channel();
        // An error drops `started_tx`, which `poll()` reports as a failure.
        let _ = std::thread::Builder::new()
            .name("meter".to_string())
            .spawn(move || {
                // Nothing is sent on these two: `recv` returns when the other
                // end drops.
                if let Some(ended) = previous {
                    let _ = ended.recv_timeout(STOP_WAIT);
                }
                // Replaced by another start meanwhile.
                if stopped.try_recv() == Err(mpsc::TryRecvError::Disconnected) {
                    return;
                }
                match start() {
                    MeterStatus::Running(stream, input) => {
                        if started_tx.send(Ok(input)).is_ok() {
                            let _ = stopped.recv();
                        }
                        drop(stream);
                    }
                    MeterStatus::Failed(e) => {
                        let _ = started_tx.send(Err(e));
                    }
                }
                drop(ended_tx);
            });
        Self {
            started,
            _stop: stop,
            ended,
            begun: Some(Instant::now()),
        }
    }

    /// What happened since the last call, without waiting.
    pub fn poll(&mut self, now: Instant) -> Option<MeterNews> {
        match self.started.try_recv() {
            Ok(outcome) => {
                self.begun = None;
                Some(match outcome {
                    Ok(input) => MeterNews::Started(input),
                    Err(e) => MeterNews::Failed(e),
                })
            }
            Err(mpsc::TryRecvError::Disconnected) => self
                .begun
                .take()
                .map(|_| MeterNews::Failed("its thread ended".to_string())),
            Err(mpsc::TryRecvError::Empty) => {
                let begun = self.begun?;
                (now.saturating_duration_since(begun) >= START_STALLED).then(|| {
                    self.begun = None;
                    MeterNews::Stalled
                })
            }
        }
    }
}

// ── start_meter ───────────────────────────────────────────────────────────────

/// Start the capture stream on `target`'s own input, or on the system
/// default input when no single input matches it or the matched one fails to
/// open. On PipeWire or PulseAudio each input is tried with the 20 ms period
/// first, then with the host's own (`PULSE_CALLBACK_HZ`).
///
/// Every audio callback pushes its peak, as `peak_dbfs * 10`, into both
/// rolling windows in `peak_window`.
///
/// Returns `MeterStatus::Running(stream, input)` on success. The caller
/// **must** keep the returned `Stream` alive for as long as metering is
/// desired — dropping it stops the audio capture.
fn start_meter(peak_window: Arc<Mutex<PeakWindow>>, target: &InputTarget) -> MeterStatus {
    // cpal probes JACK, OSS, dmix, and dsnoop during host/device enumeration.
    // These C libraries print directly to stderr when their backends are
    // unavailable — there is no way to intercept them from Rust. We suppress
    // stderr for the duration of the noisy probing phase, then restore it.
    let stderr_suppressed = StderrSuppressor::new();

    // PipeWire or PulseAudio when one is running on Linux, else ALSA.
    let host = cpal::default_host();

    // The device's own input first, then the default input, each with its
    // config (or why it has none).
    let mut candidates = Vec::new();
    if let Some((device, name)) = device_input(&host, target) {
        candidates.push((device, MeterInput::Device(name)));
    }
    if let Some(device) = host.default_input_device() {
        candidates.push((device, MeterInput::Default));
    }
    let candidates: Vec<_> = candidates
        .into_iter()
        .map(|(device, input)| {
            let config = device
                .default_input_config()
                .map_err(|e| format!("Cannot get input config: {e}"));
            (device, input, config)
        })
        .collect();

    // Probing is done; restore stderr before building the stream.
    drop(stderr_suppressed);

    let fixed_periods: &[bool] = if is_pulse(&host) {
        &[true, false]
    } else {
        &[false]
    };
    let mut last_error = "No input device found for metering".to_string();
    for (device, input, config) in candidates {
        let config = match config {
            Ok(config) => config,
            Err(e) => {
                last_error = e;
                continue;
            }
        };
        for &fixed_period in fixed_periods {
            match open_stream(&device, &config, fixed_period, Arc::clone(&peak_window)) {
                Ok(stream) => return MeterStatus::Running(stream, input),
                Err(e) => last_error = e,
            }
        }
    }
    MeterStatus::Failed(last_error)
}

/// Build and start a capture stream on `device` with `config`, asking for the
/// 20 ms period when `fixed_period` is set.
fn open_stream(
    device: &Device,
    config: &cpal::SupportedStreamConfig,
    fixed_period: bool,
    peak_window: Arc<Mutex<PeakWindow>>,
) -> Result<Stream, String> {
    let mut stream_config: StreamConfig = config.config();
    if fixed_period {
        stream_config.buffer_size =
            cpal::BufferSize::Fixed(stream_config.sample_rate / PULSE_CALLBACK_HZ);
    }

    // Stream errors need no handling: once callbacks stop, the windows expire
    // and the UI shows no reading.
    let err_fn = |_e: cpal::Error| {};

    use cpal::SampleFormat;
    let stream = match config.sample_format() {
        SampleFormat::F32 => build_stream::<f32>(device, &stream_config, peak_window, err_fn),
        SampleFormat::I16 => build_stream::<i16>(device, &stream_config, peak_window, err_fn),
        SampleFormat::U16 => build_stream::<u16>(device, &stream_config, peak_window, err_fn),
        SampleFormat::I8 => build_stream::<i8>(device, &stream_config, peak_window, err_fn),
        SampleFormat::U8 => build_stream::<u8>(device, &stream_config, peak_window, err_fn),
        SampleFormat::I24 => build_stream::<cpal::I24>(device, &stream_config, peak_window, err_fn),
        SampleFormat::I32 => build_stream::<i32>(device, &stream_config, peak_window, err_fn),
        SampleFormat::U32 => build_stream::<u32>(device, &stream_config, peak_window, err_fn),
        SampleFormat::F64 => build_stream::<f64>(device, &stream_config, peak_window, err_fn),
        // Rare formats (64-bit ints, U24, DSD): ask for f32. That works where the
        // host converts (ALSA's default plug, PipeWire); elsewhere it fails and
        // the UI shows "Meter unavailable".
        _ => build_stream::<f32>(device, &stream_config, peak_window, err_fn),
    }
    .map_err(|e| format!("Cannot build meter stream: {e}"))?;
    stream
        .play()
        .map_err(|e| format!("Cannot start meter stream: {e}"))?;
    Ok(stream)
}

/// `target`'s own input on `host`, with its name, when exactly one matches.
/// Never on plain ALSA (see the module doc).
fn device_input(host: &cpal::Host, target: &InputTarget) -> Option<(Device, String)> {
    if is_alsa(host) {
        return None;
    }
    let inputs: Vec<(Device, String, String)> = host
        .input_devices()
        .ok()?
        .map(|device| {
            let id = device
                .id()
                .map(|id| id.id().to_string())
                .unwrap_or_default();
            let name = device
                .description()
                .map(|description| description.name().to_string())
                .unwrap_or_default();
            (device, id, name)
        })
        .collect();
    let listed: Vec<(&str, &str)> = inputs
        .iter()
        .map(|(_, id, name)| (id.as_str(), name.as_str()))
        .collect();
    let index = matching_input(&listed, target)?;
    let (device, id, name) = inputs.into_iter().nth(index)?;
    Some((device, if name.is_empty() { id } else { name }))
}

/// The index of the one input in `inputs` (ID, name) that is `target`: the
/// one whose ID or name holds its USB serial, or failing that the one whose
/// name holds its product string as whole words (`names_product()`). `None`
/// when none or several match. PulseAudio's monitor sources (what an output
/// plays) are never the mic, and carry the same serial.
fn matching_input(inputs: &[(&str, &str)], target: &InputTarget) -> Option<usize> {
    let candidates: Vec<(usize, &str, &str)> = inputs
        .iter()
        .enumerate()
        .filter(|(_, (id, _))| !id.ends_with(".monitor"))
        .map(|(index, (id, name))| (index, *id, *name))
        .collect();
    let only = |is_target: &dyn Fn(&str, &str) -> bool| {
        let mut matches = candidates
            .iter()
            .filter(|(_, id, name)| is_target(id, name));
        match (matches.next(), matches.next()) {
            (Some((index, _, _)), None) => Some(*index),
            _ => None,
        }
    };
    let serial = target
        .usb_serial
        .map(squash)
        .filter(|serial| serial.len() >= MIN_SERIAL_LEN);
    let product = target
        .product
        .map(words)
        .filter(|product| !product.is_empty());
    serial
        .and_then(|serial| {
            only(&|id: &str, name: &str| {
                squash(id).contains(&serial) || squash(name).contains(&serial)
            })
        })
        .or_else(|| {
            product.and_then(|product| only(&|_: &str, name: &str| names_product(name, &product)))
        })
}

/// Lowercase ASCII letters and digits only: PipeWire writes a serial's
/// spaces and `#` as `_` in an input's ID.
fn squash(text: &str) -> String {
    text.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Lowercase words of letters, digits and `+`: "Microphone (Shure MV7+)" is
/// microphone, shure, mv7+.
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '+'))
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

/// Whether `name` holds `product`'s words in a row, and not as the start of a
/// later generation's name: "Shure MV6" is in "Shure MV6 Mono" but not in
/// "Shure MV6 Gen 2 Mono", and "+" counts, so "Shure MV7" isn't "Shure MV7+".
fn names_product(name: &str, product: &[String]) -> bool {
    let name = words(name);
    name.windows(product.len()).enumerate().any(|(at, run)| {
        let rest = &name[at + product.len()..];
        let later_generation = rest.first().is_some_and(|word| word == "gen");
        run == product && !later_generation
    })
}

#[cfg(target_os = "linux")]
fn is_alsa(host: &cpal::Host) -> bool {
    host.id() == cpal::HostId::Alsa
}

#[cfg(not(target_os = "linux"))]
fn is_alsa(_host: &cpal::Host) -> bool {
    false
}

#[cfg(target_os = "linux")]
fn is_pulse(host: &cpal::Host) -> bool {
    host.id() == cpal::HostId::PulseAudio
}

#[cfg(not(target_os = "linux"))]
fn is_pulse(_host: &cpal::Host) -> bool {
    false
}

// ── Stderr suppressor ─────────────────────────────────────────────────────────

/// Temporarily redirects file descriptor 2 (stderr) to `/dev/null` for the
/// lifetime of this value. Restores the original fd on drop.
///
/// This is necessary because cpal's ALSA and JACK backends print directly to
/// stderr via their C libraries during device enumeration, with no Rust-level
/// hook available to suppress them. The suppression window is kept as short as
/// possible — only the probing calls, not stream construction or playback.
///
/// On Windows, cpal's WASAPI backend does not write to stderr during probing,
/// so the non-unix impl is a no-op that keeps `start_meter()` unconditional.
///
/// Safety (unix): `dup` / `dup2` / `open` are async-signal-safe and do not
/// interact with Rust's I/O machinery. The meter thread doesn't write to stderr
/// inside the suppression window; an error the main thread prints in that
/// moment would be lost.
struct StderrSuppressor {
    #[cfg(unix)]
    saved_fd: i32,
    /// One meter thread at a time: a second one would save the first one's
    /// `/dev/null` as stderr, and put that back last.
    #[cfg(unix)]
    _turn: Option<std::sync::MutexGuard<'static, ()>>,
}

#[cfg(unix)]
static STDERR_TURN: Mutex<()> = Mutex::new(());

#[cfg(unix)]
impl StderrSuppressor {
    fn new() -> Self {
        // Taken only while another start still probes, stuck on a sound server
        // that doesn't answer: stderr is silenced already, so don't wait.
        let turn = match STDERR_TURN.try_lock() {
            Ok(turn) => turn,
            Err(std::sync::TryLockError::Poisoned(turn)) => turn.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                return Self {
                    saved_fd: -1,
                    _turn: None,
                };
            }
        };
        // SAFETY: dup(2) duplicates the stderr fd; we check for failure.
        let saved_fd = unsafe { libc::dup(2) };
        if saved_fd >= 0 {
            // SAFETY: open + dup2 are well-defined POSIX operations.
            let devnull = unsafe { libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY) };
            if devnull >= 0 {
                unsafe { libc::dup2(devnull, 2) };
                unsafe { libc::close(devnull) };
            }
        }
        Self {
            saved_fd,
            _turn: Some(turn),
        }
    }
}

#[cfg(unix)]
impl Drop for StderrSuppressor {
    fn drop(&mut self) {
        if self.saved_fd >= 0 {
            // SAFETY: restore the original stderr fd we saved in new().
            unsafe {
                libc::dup2(self.saved_fd, 2);
                libc::close(self.saved_fd);
            }
        }
    }
}

#[cfg(not(unix))]
impl StderrSuppressor {
    fn new() -> Self {
        Self {}
    }
}

#[cfg(not(unix))]
impl Drop for StderrSuppressor {
    fn drop(&mut self) {}
}

// ── Stream builder ────────────────────────────────────────────────────────────

/// Convert a dBFS reading to tenths of a dB, clamped to
/// `[METER_FLOOR_DB, METER_CEILING_DB]` and rounded.
pub fn dbfs_to_x10(dbfs: f64) -> i32 {
    let clamped = if dbfs.is_nan() {
        f64::from(METER_FLOOR_DB)
    } else {
        dbfs.clamp(f64::from(METER_FLOOR_DB), f64::from(METER_CEILING_DB))
    };
    (clamped * 10.0).round() as i32
}

/// Sample-peak level of one callback buffer (all channels) as `dbfs * 10`,
/// rounded and clamped to `[METER_FLOOR_DB, METER_CEILING_DB]`.
fn peak_dbfs_x10<S>(data: &[S]) -> i32
where
    S: SizedSample,
    f32: FromSample<S>,
{
    let peak: f32 = data
        .iter()
        .map(|&s| <f32 as FromSample<S>>::from_sample_(s).abs())
        .fold(0.0_f32, f32::max);
    let dbfs = if peak > 0.0 {
        20.0 * peak.log10()
    } else {
        METER_FLOOR_DB
    };
    dbfs_to_x10(f64::from(dbfs))
}

/// Build a typed input stream for sample type `S` that pushes each callback's
/// `peak_dbfs_x10()` into both rolling windows.
fn build_stream<S>(
    device: &Device,
    config: &StreamConfig,
    peak_window: Arc<Mutex<PeakWindow>>,
    err_fn: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<Stream, cpal::Error>
where
    S: SizedSample + Send + 'static,
    f32: FromSample<S>,
{
    // Peak of callbacks that couldn't take the lock, carried into the next
    // push so a brief transient (or clip) is never dropped.
    let mut pending = METER_SILENT;
    device.build_input_stream(
        *config,
        move |data: &[S], _info: &cpal::InputCallbackInfo| {
            pending = pending.max(peak_dbfs_x10(data));
            // try_lock avoids blocking the audio thread while the render
            // thread reads the windows.
            if let Ok(mut pw) = peak_window.try_lock() {
                pw.push(Instant::now(), pending);
                pending = METER_SILENT;
            }
        },
        err_fn,
        None, // no timeout
    )
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    // As cpal's PulseAudio host listed them under PipeWire (2026-10-31), with
    // the serial made up.
    const GEN2_SERIAL: &str = "MVX2U GEN 2#2-0123456789abcdef0123456789abcdef";
    const PULSE_INPUTS: [(&str, &str); 4] = [
        (
            "alsa_output.usb-Shure_Inc_Shure_MVX2U_GEN_2_MVX2U_GEN_2_2-0123456789abcdef0123456789abcdef-01.analog-stereo.monitor",
            "Monitor of Shure MVX2U GEN 2 Analog Stereo",
        ),
        (
            "alsa_input.usb-Shure_Inc_Shure_MVX2U_GEN_2_MVX2U_GEN_2_2-0123456789abcdef0123456789abcdef-01.mono-fallback",
            "Shure MVX2U GEN 2 Mono",
        ),
        (
            "alsa_output.usb-SMSL_SMSL_USB_AUDIO-00.playback.0.0.monitor",
            "Monitor of SMSL RAW-MDA1",
        ),
        (
            "alsa_output.usb-FIIO_FiiO_K11_R2R-01.playback.0.0.monitor",
            "Monitor of FiiO K11 R2R",
        ),
    ];

    fn target<'a>(usb_serial: Option<&'a str>, product: Option<&'a str>) -> InputTarget<'a> {
        InputTarget {
            usb_serial,
            product,
        }
    }

    #[test]
    fn matching_input_finds_the_source_by_serial_and_skips_its_monitor() {
        let found = matching_input(&PULSE_INPUTS, &target(Some(GEN2_SERIAL), None));
        assert_eq!(found, Some(1));
    }

    #[test]
    fn matching_input_tells_two_of_a_model_apart_by_serial() {
        let inputs = [
            (
                "alsa_input.usb-Shure_Inc_Shure_MVX2U_GEN_2_MVX2U_GEN_2_2-aaaa1111-01.mono-fallback",
                "Shure MVX2U GEN 2 Mono",
            ),
            (
                "alsa_input.usb-Shure_Inc_Shure_MVX2U_GEN_2_MVX2U_GEN_2_2-bbbb2222-01.mono-fallback",
                "Shure MVX2U GEN 2 Mono",
            ),
        ];
        let product = Some("Shure MVX2U GEN 2");
        let second = target(Some("MVX2U GEN 2#2-bbbb2222"), product);
        assert_eq!(matching_input(&inputs, &second), Some(1));
        // Without a serial the product names both, so neither is picked.
        assert_eq!(matching_input(&inputs, &target(None, product)), None);
    }

    #[test]
    fn matching_input_falls_back_to_the_product_name() {
        let inputs = [
            ("{0.0.1.00000000}.{1111}", "Microphone (Realtek Audio)"),
            ("{0.0.1.00000000}.{2222}", "Microphone (Shure MV7+)"),
        ];
        let mv7_plus = target(Some("no-such-serial-anywhere"), Some("Shure MV7+"));
        assert_eq!(matching_input(&inputs, &mv7_plus), Some(1));
    }

    #[test]
    fn matching_input_never_takes_a_sibling_models_input_by_name() {
        let inputs = [
            ("{1}", "Microphone (Shure MV6 Gen 2)"),
            ("{2}", "Microphone (Shure MV7+)"),
            ("{3}", "Shure MVX2U GEN 2 Mono"),
        ];
        for product in ["Shure MV6", "Shure MV7", "Shure MVX2U"] {
            assert_eq!(
                matching_input(&inputs, &target(None, Some(product))),
                None,
                "{product}"
            );
        }
        assert_eq!(
            matching_input(&inputs, &target(None, Some("Shure MV6 Gen 2"))),
            Some(0)
        );
        assert_eq!(
            matching_input(&inputs, &target(None, Some("Shure MVX2U GEN 2"))),
            Some(2)
        );
    }

    #[test]
    fn matching_input_ignores_a_short_or_missing_serial_and_an_empty_product() {
        assert_eq!(
            matching_input(&PULSE_INPUTS, &target(Some("2"), None)),
            None
        );
        assert_eq!(matching_input(&PULSE_INPUTS, &target(None, Some(""))), None);
        assert_eq!(matching_input(&PULSE_INPUTS, &InputTarget::default()), None);
    }

    // ── RollingWindow ─────────────────────────────────────────────────────────

    #[test]
    fn rolling_window_boundary_sample_is_kept() {
        // A sample exactly at the boundary (0.9 s ago in a 1.0 s window) must
        // not be evicted.
        let mut w = RollingWindow::new(1.0);
        let recent = Instant::now() - Duration::from_millis(900);
        let now = Instant::now();

        w.push(recent, -200);
        w.push(now, -400);

        assert_eq!(
            w.max(Instant::now()),
            Some(-200),
            "sample within the window boundary must be retained"
        );
    }

    // ── PeakWindow ────────────────────────────────────────────────────────────

    /// A start that never returns is reported once, without blocking the
    /// caller; a failure is passed on, also when it comes after that.
    #[test]
    fn a_stalled_meter_start_blocks_nothing() {
        let (release, wait) = mpsc::channel::<()>();
        let mut meter = Meter::spawn_with(None, move || {
            let _ = wait.recv();
            MeterStatus::Failed("late".to_string())
        });
        let now = Instant::now();
        assert_eq!(meter.poll(now), None);
        assert_eq!(meter.poll(now + START_STALLED), Some(MeterNews::Stalled));
        assert_eq!(meter.poll(now + START_STALLED * 2), None);

        drop(release);
        let deadline = Instant::now() + Duration::from_secs(5);
        let news = loop {
            match meter.poll(now) {
                None if Instant::now() < deadline => std::thread::yield_now(),
                news => break news,
            }
        };
        assert_eq!(news, Some(MeterNews::Failed("late".to_string())));
        assert_eq!(meter.poll(now + START_STALLED * 3), None);
    }

    /// A restart opens the input only once the meter before it let go of it.
    #[test]
    fn a_new_meter_waits_for_the_one_before() {
        let (tx, order) = mpsc::channel();
        let (replaced_tx, last_tx) = (tx.clone(), tx.clone());
        let (begun_tx, begun) = mpsc::channel();
        let first = Meter::spawn_with(None, move || {
            let _ = begun_tx.send(());
            std::thread::sleep(Duration::from_millis(50));
            let _ = tx.send("first ends");
            MeterStatus::Failed(String::new())
        });
        begun.recv().expect("the first one starts");
        // Replaced while it waits, so it never opens the input.
        let replaced = Meter::spawn_with(Some(first), move || {
            let _ = replaced_tx.send("replaced starts");
            MeterStatus::Failed(String::new())
        });
        let _last = Meter::spawn_with(Some(replaced), move || {
            let _ = last_tx.send("last starts");
            MeterStatus::Failed(String::new())
        });
        assert_eq!(
            order.iter().collect::<Vec<_>>(),
            ["first ends", "last starts"]
        );
    }

    #[test]
    fn peak_window_short_evicts_before_long() {
        let mut pw = PeakWindow::new();

        // 500 ms ago: within long (3 s) but outside short (0.3 s).
        let old = Instant::now() - Duration::from_millis(500);
        let now = Instant::now();

        pw.push(old, -100);
        // Push a low value now to trigger eviction in the short window.
        pw.push(now, -500);

        assert_eq!(
            pw.short.max(Instant::now()),
            Some(-500),
            "short window must evict the 500ms-old sample"
        );
        assert_eq!(
            pw.long.max(Instant::now()),
            Some(-100),
            "long window must still hold the 500ms-old sample"
        );
    }

    #[test]
    fn rolling_window_expires_without_new_pushes() {
        // A stalled stream must not leave the last reading frozen on screen.
        let mut w = RollingWindow::new(0.3);
        let t = Instant::now();
        w.push(t, -100);
        assert_eq!(w.max(t + Duration::from_millis(200)), Some(-100));
        assert!(w.max(t + Duration::from_millis(400)).is_none());
    }

    #[test]
    fn rolling_window_max_since_excludes_earlier_samples() {
        let mut w = RollingWindow::new(0.3);
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let since = at(500);
        // Still inside the 0.3 s window at 500 ms, but timestamped before `since`.
        w.push(at(400), 0);
        w.push(at(499), -10);
        assert_eq!(w.max_since(at(500), since), None);
        // Exact boundary (`ts == since`) and later samples are included.
        w.push(at(500), -224);
        assert_eq!(w.max_since(at(600), since), Some(-224));
        w.push(at(600), -180);
        assert_eq!(w.max_since(at(650), since), Some(-180));
        // Samples still expire once older than `keep_secs`, even after `since`.
        assert_eq!(w.max_since(at(1_000), since), None);
    }

    // ── peak_dbfs_x10 ─────────────────────────────────────────────────────────

    #[test]
    fn peak_dbfs_x10_matches_reference_levels() {
        // Full scale in either polarity is 0 dBFS.
        assert_eq!(peak_dbfs_x10(&[0.0_f32, -1.0, 0.5]), 0);
        assert_eq!(peak_dbfs_x10(&[i16::MIN, 0]), 0);
        // Half scale is -6.0 dBFS; a tenth is -20.0 dBFS.
        assert_eq!(peak_dbfs_x10(&[0.5_f32]), -60);
        assert_eq!(peak_dbfs_x10(&[0.1_f32]), -200);
        assert_eq!(peak_dbfs_x10(&[16384_i16]), -60);
        // u16 midpoint is silence; anything below the floor clamps to it.
        assert_eq!(peak_dbfs_x10(&[32768_u16]), -600);
        assert_eq!(peak_dbfs_x10(&[0.0001_f32]), -600);
        assert_eq!(peak_dbfs_x10::<f32>(&[]), -600);
        // Rounds rather than truncates: -2.96 dB is -3.0, not -2.9.
        assert_eq!(peak_dbfs_x10(&[10f32.powf(-2.96 / 20.0)]), -30);
        // Past full scale it caps, so the gain check's arithmetic can't overflow.
        assert_eq!(peak_dbfs_x10(&[f32::INFINITY]), 200);
    }

    #[test]
    fn dbfs_to_x10_clamps_and_rounds() {
        assert_eq!(dbfs_to_x10(-12.5), -125);
        assert_eq!(dbfs_to_x10(-2.96), -30);
        assert_eq!(dbfs_to_x10(0.0), 0);
        assert_eq!(dbfs_to_x10(f64::from(METER_FLOOR_DB)), -600);
        assert_eq!(dbfs_to_x10(f64::from(METER_CEILING_DB)), 200);
        assert_eq!(dbfs_to_x10(-100.0), -600);
        assert_eq!(dbfs_to_x10(-1e20), -600);
        assert_eq!(dbfs_to_x10(f64::NEG_INFINITY), -600);
        assert_eq!(dbfs_to_x10(50.0), 200);
        assert_eq!(dbfs_to_x10(1e20), 200);
        assert_eq!(dbfs_to_x10(f64::INFINITY), 200);
        assert_eq!(dbfs_to_x10(f64::NAN), -600);
    }
}
