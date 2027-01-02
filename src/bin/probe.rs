//! MVX2U / MVX2U Gen 2 / MV6 / MV6 Gen 2 / MV7+ HID Feature Address Probe
//!
//! Not for the original MV7 (PID 0x1012): it speaks an ASCII command shell, not
//! the binary protocol swept here. See `protocol::mv7_text`.
//!
//! Systematically sweeps unknown feature address ranges, sending CMD_GET_FEAT
//! for each address and logging every valid response. Helps discover undocumented
//! features such as native preset slots and monitor mix addresses.
//!
//! Usage:
//!   cargo run --features probe --bin shurectl-probe             # the one supported device plugged in
//!   cargo run --features probe --bin shurectl-probe -- --pid 0x1013  # target MVX2U Gen 1
//!   cargo run --features probe --bin shurectl-probe -- --pid 0x1033  # target MVX2U Gen 2
//!   cargo run --features probe --bin shurectl-probe -- --pid 0x1019  # target MV7+
//!   cargo run --features probe --bin shurectl-probe -- --pid 0x1026  # target MV6
//!   cargo run --features probe --bin shurectl-probe -- --pid 0x1035  # target MV6 Gen 2
//!   cargo run --features probe --bin shurectl-probe -- --output results.txt
//!   cargo run --features probe --bin shurectl-probe -- --page 0x03
//!   cargo run --features probe --bin shurectl-probe -- --also-mix-class  # try is_mix=0x01 for every address
//!   cargo run --features probe --bin shurectl-probe -- --also-lock-class  # CMD_GET_LOCK at prefix 0x06 and 0x00
//!   cargo run --features probe --bin shurectl-probe -- --page 0x01 --also-mix-class  # hunt for MVX2U-style mix features
//!
//! The tool is READ-ONLY — it only sends GET packets, never SET or CONFIRM.
//! It is safe to run against a live device; no settings will be changed.
//!
//! On Linux every program with the device open gets every reply, so a sweep
//! beside shurectl would mix the two up. There the probe holds the lock
//! shurectl takes for each exchange (`hold_device()`) for the whole sweep: a
//! shurectl left open says another one has the device until it ends.
//!
//! # Prefix bytes
//!
//! The payload of every GET packet starts with a prefix byte before the feature address:
//!   0x00 — standard features (used for almost everything)
//!   0x01 — mix features (used for MVX2U monitor mix at [0x01, 0x86])
//!   0x06 — lock features (used for config lock at [0x00, 0xA6])
//!
//! The command class (CMD_GET_FEAT vs CMD_GET_LOCK) and the prefix byte are
//! independent. Config lock uses CMD_GET_LOCK with prefix 0x06, but the identity
//! strings — device name [0x00, 0x12], serial [0x00, 0x02], firmware [0x00, 0x09]
//! — use CMD_GET_LOCK with the standard prefix 0x00. --also-lock-class therefore
//! sweeps the lock command class at both 0x06 and 0x00.
//!
//! # Monitor mix: one address, a channel per prefix
//!
//! FEAT_MIX [0x01, 0x86] answers at a different payload prefix per model:
//! 0x00 is the mic level (MVX2U Gen 2, MV6, MV6 Gen 2, MV7+), 0x01 the MVX2U Gen 1
//! balance, and 0x03 the playback level (MVX2U Gen 2, MV6 Gen 2, MV7+; MV6 expected
//! but unconfirmed). The standard sweep reads
//! that address at all three, so whichever channels a model has show up. (It
//! used to force 0x01 there, which hid the MV6 family's monitor levels, and is
//! likely why the original MV6 was once thought to answer only after a SET.) The
//! MVX2U Gen 2 and MV6 Gen 2 answer straight away, after a factory reset and a
//! replug; the original MV6 is unchecked at prefix 0x00.
//!
//! Use Wireshark (not this probe) to investigate SET framing, such as the
//! HDR_CONSTANT=0x00 the MV6 family's mix SETs need.

use std::fmt::Write as FmtWrite;
use std::fs;
#[cfg(target_os = "linux")]
use std::fs::{File, TryLockError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use clap::Parser;
use hidapi::{HidApi, HidDevice};

/// The probe is a separate binary target, so it cannot reach `shurectl`'s own
/// modules through `crate::`. `protocol.rs` and its submodules in `protocol/`
/// have no dependencies of their own, so they are compiled directly into the
/// probe instead of re-implementing the CRC, the packet framing, and the
/// response parser here. `dead_code` is allowed because the probe only
/// exercises the read-only slice of the protocol.
#[allow(dead_code)]
#[path = "../protocol.rs"]
mod protocol;

use protocol::PACKET_SIZE;

const VID: u16 = 0x14ED;
/// MVX2U Gen 1
const PID_MVX2U: u16 = 0x1013;
/// MVX2U Gen 2
const PID_MVX2U_GEN2: u16 = 0x1033;
/// MV6
const PID_MV6: u16 = 0x1026;
/// MV6 Gen 2
const PID_MV6_GEN2: u16 = 0x1035;
/// MV7+
const PID_MV7_PLUS: u16 = 0x1019;
/// Models the probe can sweep. The original MV7 is left out: it speaks a text shell.
const SUPPORTED_PIDS: [u16; 5] = [
    PID_MVX2U,
    PID_MVX2U_GEN2,
    PID_MV6,
    PID_MV6_GEN2,
    PID_MV7_PLUS,
];
/// How long to wait for each GET's reply. Replies take a few ms; a slower one is
/// not lost, because `Probe::get()` logs it as stray when it turns up later.
const READ_TIMEOUT: Duration = Duration::from_millis(50);

const CMD_GET_FEAT: [u8; 3] = [0x01, 0x02, 0x02];
const CMD_GET_LOCK: [u8; 3] = [0x01, 0x02, 0x01];

const KNOWN_FEATURES: &[([u8; 2], &str)] = &[
    (
        [0x00, 0xA6],
        "LOCK (Gen1 only — not present on Gen2 or MV6)",
    ),
    ([0x01, 0x02], "GAIN"),
    ([0x01, 0x04], "MUTE"),
    ([0x01, 0x06], "HPF"),
    ([0x01, 0x51], "LIMITER (Gen1/Gen2/MV7+)"),
    ([0x01, 0x58], "DENOISER (MV6/MV6 Gen 2/Gen2/MV7+)"),
    ([0x01, 0x5C], "COMPRESSOR (Gen1/Gen2/MV7+)"),
    ([0x01, 0x66], "PHANTOM (Gen1/Gen2)"),
    ([0x01, 0x82], "AUTO_POSITION (Gen1 only)"),
    ([0x01, 0x83], "AUTO_TONE (Gen1 only)"),
    ([0x01, 0x85], "AUTO_LEVEL"),
    (
        [0x01, 0x86],
        "MONITOR_MIX (prefix 0x00: mic level, MVX2U Gen 2, MV6 family, MV7+; 0x01: Gen1 balance; 0x03: playback level, MVX2U Gen 2, MV6 Gen 2, MV7+, MV6 unconfirmed)",
    ),
    (
        [0x01, 0x78],
        "MV6G2_PRESET (0=Speech, 1=Singing, 3=Instrument, 0xFF=none)",
    ),
    (
        [0x01, 0x87],
        "AUTO_GAIN (Gen1) / TARGET_LEVEL (MV6 Gen 2; 0/1/2 = Low/Med/High)",
    ),
    ([0x01, 0x88], "MV6G2_ADAPTATION_RATE (0=Slow, 1=Fast)"),
    ([0x01, 0xD1], "MV6G2_DENOISER_LEVEL (1–100%)"),
    ([0x01, 0xF3], "GAIN_LOCK (MV6/MV6 Gen 2/Gen2)"),
    (
        [0x01, 0xF4],
        "UNKNOWN_F4 (GET always returns 0x00 on MV6; not mute btn disable)",
    ),
    (
        [0x0C, 0x00],
        "MV6_MUTE_BTN_DISABLE (MV6/MV6 Gen 2/MV7+ — GET: CMD_GET_LOCK, payload=[0x0C,0x00,0x60], resp feat=[0x00,0x60]; SET: CMD_SET_LOCK, HDR_CONSTANT=0x00; inverted: 0x00=disabled, 0x01=active)",
    ),
    ([0x02, 0x00], "EQ_MASTER (Gen1 only — not present on Gen2)"),
    ([0x02, 0x04], "TONE_SLIDER (MV6/MV6 Gen 2/Gen2/MV7+)"),
    ([0x02, 0x05], "MV6G2_TONE_MODE (0=Simple, 1=Advanced)"),
    (
        [0x02, 0x10],
        "EQ_100HZ_EN (Gen1 only — not present on Gen2)",
    ),
    (
        [0x02, 0x11],
        "EQ_100HZ_FREQ_RO (Gen2 only — read-only, always 100)",
    ),
    ([0x02, 0x14], "EQ_100HZ_GAIN (Gen1/Gen2/MV6 Gen 2)"),
    (
        [0x02, 0x20],
        "EQ_250HZ_EN (Gen1 only — not present on Gen2)",
    ),
    (
        [0x02, 0x21],
        "EQ_250HZ_FREQ_RO (Gen2 only — read-only, always 250)",
    ),
    ([0x02, 0x24], "EQ_250HZ_GAIN (Gen1/Gen2/MV6 Gen 2)"),
    ([0x02, 0x30], "EQ_1KHZ_EN (Gen1 only — not present on Gen2)"),
    (
        [0x02, 0x31],
        "EQ_1KHZ_FREQ_RO (Gen2 only — read-only, always 1000)",
    ),
    ([0x02, 0x34], "EQ_1KHZ_GAIN (Gen1/Gen2/MV6 Gen 2)"),
    ([0x02, 0x40], "EQ_4KHZ_EN (Gen1 only — not present on Gen2)"),
    (
        [0x02, 0x41],
        "EQ_4KHZ_FREQ_RO (Gen2 only — read-only, always 4000)",
    ),
    ([0x02, 0x44], "EQ_4KHZ_GAIN (Gen1/Gen2/MV6 Gen 2)"),
    (
        [0x02, 0x50],
        "EQ_10KHZ_EN (Gen1 only — not present on Gen2)",
    ),
    (
        [0x02, 0x51],
        "EQ_10KHZ_FREQ_RO (Gen2 only — read-only, always 10000)",
    ),
    ([0x02, 0x54], "EQ_10KHZ_GAIN (Gen1/Gen2/MV6 Gen 2)"),
    ([0x03, 0x81], "POPPER_STOPPER (MV6/MV6 Gen 2/Gen2/MV7+)"),
    ([0x03, 0x82], "MV7+_REVERB_OUTPUT (MV7+ only — 0=off, 1=on)"),
    (
        [0x03, 0x83],
        "MV7+_REVERB_TYPE (MV7+ only — 0=Plate, 1=Hall, 2=Studio)",
    ),
    ([0x03, 0x84], "MV7+_REVERB_INTENSITY (MV7+ only — 0–100)"),
    (
        [0x03, 0x85],
        "MV7+_REVERB_MONITOR (MV7+ only — 0=off, 1=on)",
    ),
];

/// Known addresses for the MV7+ lock command class (cmd=[01,02,01]).
/// These use payload [page, 0x00, sub_addr] — a 3-level address scheme not
/// covered by the standard 2-level sweep. Discovered via Wireshark captures;
/// the meanings match the `MV7_LED_SUB_*` constants in `protocol.rs`.
/// Keys: [page, sub_addr] (the 3rd byte is the discriminator within the page).
const KNOWN_MV7_LOCK_ADDRS: &[([u8; 2], &str)] = &[
    (
        [0x0C, 0x42],
        "MV7+_LED_BRIGHTNESS (0x03=Low, 0x04=Med, 0x05=High, 0x06=Max)",
    ),
    (
        [0x0C, 0x60],
        "MV6/MV6 Gen 2/MV7+_MUTE_BTN_DISABLE (0x00=disabled, 0x01=active)",
    ),
    (
        [0x0C, 0x96],
        "MV7+_LED_LIVE_THEME (0=Default, 1=Seaside, 2=Space, 3=Fruity, 4=Custom)",
    ),
    (
        [0x0C, 0x98],
        "MV7+_LED_LIVE_EDGE (4 bytes: [0x00, R, G, B])",
    ),
    (
        [0x0C, 0x99],
        "MV7+_LED_LIVE_MIDDLE (4 bytes: [0x00, R, G, B])",
    ),
    (
        [0x0C, 0xA0],
        "MV7+_LED_LIVE_INTERIOR (4 bytes: [0x00, R, G, B])",
    ),
    (
        [0x0C, 0xA2],
        "MV7+_LED_SOLID_COLOR (4 bytes: [0x00, R, G, B])",
    ),
    (
        [0x0C, 0xA3],
        "MV7+_LED_PULSING_COLOR (4 bytes: [0x00, R, G, B])",
    ),
    (
        [0x0C, 0xA4],
        "MV7+_LED_BEHAVIOR (0x00=Live, 0x01=Pulsing, 0x02=Solid)",
    ),
    (
        [0x0C, 0xA5],
        "MV7+_LED_SOLID_THEME (0x00=Shure, 0x01=Custom)",
    ),
    (
        [0x0C, 0xA6],
        "MV7+_LED_PULSING_THEME (0x00=Shure, 0x01=Custom; reply address aliases FEAT_LOCK)",
    ),
];

#[derive(Parser)]
#[command(
    name = "probe",
    about = "Shure HID feature address probe — discovers undocumented feature addresses (READ-ONLY)"
)]
struct Cli {
    /// Target device PID in hex. Detected when exactly one supported device is plugged in.
    /// Use 0x1013 for MVX2U Gen 1, 0x1033 for MVX2U Gen 2, 0x1019 for MV7+, 0x1026 for MV6,
    /// 0x1035 for MV6 Gen 2.
    #[arg(long)]
    pid: Option<String>,

    /// Output file for results. Defaults to probe_results.txt.
    #[arg(long, short, default_value = "probe_results.txt")]
    output: String,

    /// Only sweep a specific page (e.g. 0x03). Sweeps pages 0x00–0x0F if omitted.
    #[arg(long)]
    page: Option<String>,

    /// Also sweep every address with the CMD_GET_LOCK command class, using both
    /// payload prefix 0x06 (config-lock features) and prefix 0x00. The prefix 0x00
    /// pass surfaces the identity strings — device name [0x00, 0x12], serial
    /// [0x00, 0x02], firmware [0x00, 0x09] — which answer to the lock command
    /// class but the standard prefix rather than 0x06.
    #[arg(long)]
    also_lock_class: bool,

    /// Also sweep every address with is_mix=0x01 prefix (hunts for mix-class features
    /// like the MVX2U Gen 1 monitor mix, which requires this prefix byte).
    /// The MV6 family's monitor levels at [0x01, 0x86] answer at prefixes 0x00 and
    /// 0x03, which the standard sweep already reads (see the module docs).
    #[arg(long)]
    also_mix_class: bool,

    /// Also sweep each page using the MV7+ lock-class 3-level addressing:
    /// payload=[page, 0x00, sub_addr] with CMD_GET_LOCK. This discovers features
    /// like the LED settings (page 0x0C, sub_addrs 0x42–0xA6) and mute_btn_disable (0x60)
    /// that the standard 2-level sweep cannot find. Use with --page 0x0C for MV7+.
    #[arg(long)]
    also_mv7_lock_class: bool,

    /// Delay between packets in milliseconds. Increase if the device misses responses.
    #[arg(long, default_value = "20")]
    delay_ms: u64,
}

// ── Packet builder ────────────────────────────────────────────────────────────
fn build_get_packet(seq: u8, cmd: &[u8; 3], feat_addr: [u8; 2], is_mix_or_lock: u8) -> Vec<u8> {
    let payload = [is_mix_or_lock, feat_addr[0], feat_addr[1]];
    build_get_packet_raw(seq, cmd, &payload)
}

/// Build a MV7+ lock-class GET packet using 3-level addressing: [page, 0x00, sub_addr].
/// Used for the LED settings on page 0x0C and mute_btn_disable (sub_addr 0x60).
fn build_get_packet_mv7_lock(seq: u8, page: u8, sub_addr: u8) -> Vec<u8> {
    let payload = [page, 0x00u8, sub_addr];
    build_get_packet_raw(seq, &CMD_GET_LOCK, &payload)
}

fn build_get_packet_raw(seq: u8, cmd: &[u8; 3], payload: &[u8]) -> Vec<u8> {
    protocol::build_packet(seq, cmd, payload)
}

// ── Response parser ───────────────────────────────────────────────────────────
#[derive(Debug)]
struct ParsedResponse {
    reply: protocol::Reply,
    raw: Vec<u8>,
}

fn parse_response(buf: &[u8]) -> Option<ParsedResponse> {
    Some(ParsedResponse {
        reply: protocol::parse_response(buf)?,
        raw: buf.to_vec(),
    })
}

// ── Hex dump ──────────────────────────────────────────────────────────────────
fn hex_dump(bytes: &[u8]) -> String {
    let mut out = String::new();
    for (i, chunk) in bytes.chunks(16).enumerate() {
        let _ = write!(out, "  {:04x}:  ", i * 16);
        for b in chunk {
            let _ = write!(out, "{b:02x} ");
        }
        for _ in chunk.len()..16 {
            out.push_str("   ");
        }
        out.push_str("  |");
        for &b in chunk {
            let ch = if b.is_ascii_graphic() || b == b' ' {
                b as char
            } else {
                '.'
            };
            out.push(ch);
        }
        out.push_str("|\n");
    }
    out
}

fn fmt_value_hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn known_name(addr: [u8; 2]) -> Option<&'static str> {
    KNOWN_FEATURES
        .iter()
        .find(|(a, _)| *a == addr)
        .map(|(_, name)| *name)
}

fn known_mv7_lock_name(page: u8, sub_addr: u8) -> Option<&'static str> {
    KNOWN_MV7_LOCK_ADDRS
        .iter()
        .find(|(a, _)| *a == [page, sub_addr])
        .map(|(_, name)| *name)
}

// ── Probe logic ───────────────────────────────────────────────────────────────
struct Probe {
    device: HidDevice,
    seq: u8,
    delay: Duration,
    output_log: String,
    hits: Vec<ProbeHit>,
    strays: u32,
}

#[derive(Debug)]
struct ProbeHit {
    addr: [u8; 2],
    value_bytes: Vec<u8>,
    prefix: u8,
    cmd_class: &'static str,
    is_known: bool,
    known_name: Option<&'static str>,
}

/// How long to wait for a shurectl at the device to finish its exchange, as
/// long as shurectl itself waits.
#[cfg(target_os = "linux")]
const LOCK_WAIT: Duration = Duration::from_secs(5);

/// Lock the device's hidraw node, as `device.rs`'s `open_lock_file()` does, and
/// return it to hold until the sweep ends. `None` when it can't be opened or
/// locked, where shurectl goes on without a lock too.
#[cfg(target_os = "linux")]
fn hold_device(device: &HidDevice) -> Result<Option<File>> {
    let Ok(info) = device.get_device_info() else {
        return Ok(None);
    };
    match File::open(info.path().to_string_lossy().as_ref()) {
        Ok(node) => lock_node(node, LOCK_WAIT),
        Err(_) => Ok(None),
    }
}

/// Discard replies to a shurectl that used the device between the open and the
/// lock, until nothing has come for 20 ms: the sweep would log them as STRAY.
fn discard_input(device: &HidDevice) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut buf = [0u8; PACKET_SIZE];
    while Instant::now() < deadline
        && device
            .read_timeout(&mut buf, 20)
            .map_err(|e| anyhow!("HID read failed: {e}"))?
            > 0
    {}
    Ok(())
}

#[cfg(target_os = "linux")]
fn lock_node(node: File, wait: Duration) -> Result<Option<File>> {
    let start = Instant::now();
    loop {
        match node.try_lock() {
            Ok(()) => return Ok(Some(node)),
            Err(TryLockError::WouldBlock) if start.elapsed() < wait => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(TryLockError::WouldBlock) => {
                return Err(anyhow!(
                    "shurectl or another probe is using the device. Close it, then try again."
                ));
            }
            Err(TryLockError::Error(_)) => return Ok(None),
        }
    }
}

impl Probe {
    fn new(device: HidDevice, delay_ms: u64) -> Self {
        Self {
            device,
            seq: 0,
            delay: Duration::from_millis(delay_ms),
            output_log: String::new(),
            hits: Vec::new(),
            strays: 0,
        }
    }

    fn next_seq(&mut self) -> u8 {
        let s = self.seq;
        self.seq = self.seq.wrapping_add(1);
        s
    }

    fn log(&mut self, line: &str) {
        println!("{line}");
        self.output_log.push_str(line);
        self.output_log.push('\n');
    }

    /// Send a GET and wait for the reply carrying feature address `expected`.
    ///
    /// A reply for any other address (a late answer to an earlier GET, or a
    /// report sent because someone touched the mic) is logged as STRAY rather
    /// than taken as this address's answer. Taking it would shift every later
    /// result in the sweep onto the wrong address.
    ///
    /// A reply whose prefix differs from the request's is still taken, since
    /// the echo is only confirmed on some models, but logged as a NOTE: it may
    /// be a late answer for the same address at another prefix.
    fn get(&mut self, pkt: &[u8], expected: [u8; 2]) -> Result<Option<ParsedResponse>> {
        self.device.write(pkt).context("HID write failed")?;
        std::thread::sleep(self.delay);
        let request_prefix = pkt[protocol::PREFIX_OFFSET];
        let deadline = Instant::now() + READ_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let timeout_ms = i32::try_from(remaining.as_millis()).unwrap_or(0);
            if timeout_ms == 0 {
                return Ok(None);
            }
            let mut buf = vec![0u8; PACKET_SIZE];
            let n = self
                .device
                .read_timeout(&mut buf, timeout_ms)
                .map_err(|e| anyhow!("HID read failed: {e}"))?;
            if n == 0 {
                return Ok(None);
            }
            // Input that isn't a Shure reply (the mute-button report) is skipped.
            let Some(resp) = parse_response(&buf[..n]) else {
                continue;
            };
            let reply = &resp.reply;
            if reply.feat == expected {
                if reply.prefix != request_prefix {
                    self.log(&format!(
                        "  NOTE  [{:02X} {:02X}] reply prefix=0x{:02X}, request prefix=0x{request_prefix:02X}",
                        expected[0], expected[1], reply.prefix,
                    ));
                }
                return Ok(Some(resp));
            }
            self.strays += 1;
            self.log(&format!(
                "  STRAY [{:02X} {:02X}] prefix=0x{:02X}  value: [{}]  (arrived while waiting for [{:02X} {:02X}])",
                reply.feat[0],
                reply.feat[1],
                reply.prefix,
                fmt_value_hex(&reply.value),
                expected[0],
                expected[1],
            ));
            self.log(&hex_dump(&resp.raw));
        }
    }

    fn probe_address(
        &mut self,
        cmd: &[u8; 3],
        addr: [u8; 2],
        is_mix_or_lock: u8,
    ) -> Result<Option<ParsedResponse>> {
        let seq = self.next_seq();
        let pkt = build_get_packet(seq, cmd, addr, is_mix_or_lock);
        self.get(&pkt, addr)
    }

    /// Sweep all 256 addresses on a page using CMD_GET_FEAT with is_mix=0x00.
    fn sweep_page(&mut self, page: u8) -> Result<()> {
        self.log(&format!(
            "\n── Page 0x{page:02X} sweep (CMD_GET_FEAT, prefix=0x00) ─────────────────"
        ));
        self.sweep_page_with_prefix(page, &CMD_GET_FEAT, 0x00, "standard")
    }

    /// Sweep all 256 addresses on a page using CMD_GET_FEAT with is_mix=0x01.
    /// This catches mix-class features that require the 0x01 prefix byte,
    /// like the MVX2U Gen 1 monitor mix.
    fn sweep_page_mix_class(&mut self, page: u8) -> Result<()> {
        self.log(&format!(
            "\n── Page 0x{page:02X} sweep (CMD_GET_FEAT, prefix=0x01 / mix class) ─────"
        ));
        self.sweep_page_with_prefix(page, &CMD_GET_FEAT, 0x01, "mix")
    }

    /// Sweep all 256 addresses on a page using the CMD_GET_LOCK command class,
    /// once with payload prefix 0x06 (config-lock features) and once with prefix
    /// 0x00. The command class and the payload prefix are independent: config lock
    /// at [0x00, 0xA6] answers to prefix 0x06, but the identity strings (device
    /// name [0x00, 0x12], serial [0x00, 0x02], firmware [0x00, 0x09]) answer to
    /// the same command class with the standard prefix 0x00. Sweeping both is
    /// required to surface every lock-class feature.
    fn sweep_page_lock_class(&mut self, page: u8) -> Result<()> {
        self.log(&format!(
            "\n── Page 0x{page:02X} sweep (CMD_GET_LOCK class, prefix=0x06) ────────────"
        ));
        self.sweep_page_with_prefix(page, &CMD_GET_LOCK, 0x06, "lock")?;

        self.log(&format!(
            "\n── Page 0x{page:02X} sweep (CMD_GET_LOCK class, prefix=0x00) ────────────"
        ));
        self.sweep_page_with_prefix(page, &CMD_GET_LOCK, 0x00, "lock-std")
    }

    /// Sweep all 256 sub-addresses on a page using MV7+ 3-level addressing:
    /// payload=[page, 0x00, sub_addr] with CMD_GET_LOCK.
    ///
    /// This discovers features like the LED settings ([0x0C, 0x00, 0x42..0xA6]) and
    /// mute_btn_disable ([0x0C, 0x00, 0x60]) that the standard 2-level sweep
    /// cannot find because they use a different payload structure.
    ///
    /// To probe MV7+ LED: cargo run --features probe --bin shurectl-probe -- --pid 0x1019 --page 0x0C --also-mv7-lock-class
    fn sweep_page_mv7_lock(&mut self, page: u8) -> Result<()> {
        self.log(&format!(
            "\n── Page 0x{page:02X} sweep (MV7+ lock class: [page, 0x00, sub_addr]) ────"
        ));
        let mut responded = 0u32;
        let mut new_found = 0u32;

        for sub_addr in 0x00u8..=0xFF {
            let seq = self.next_seq();
            let pkt = build_get_packet_mv7_lock(seq, page, sub_addr);
            // Replies drop the page: [0x0C, 0x00, 0x60] answers as [0x00, 0x60].
            if let Some(resp) = self.get(&pkt, [0x00, sub_addr])? {
                responded += 1;
                let is_known = known_mv7_lock_name(page, sub_addr).is_some();
                if !is_known {
                    new_found += 1;
                }
                let name_tag = known_mv7_lock_name(page, sub_addr)
                    .map(|n| format!(" [{n}]"))
                    .unwrap_or_else(|| " *** NEW ***".to_string());
                let val_hex = fmt_value_hex(&resp.reply.value);
                self.log(&format!(
                    "  RESP  [{page:02X} 00 {sub_addr:02X}]{name_tag}  value: [{val_hex}]  ({} bytes)",
                    resp.reply.value.len(),
                ));
                if !is_known {
                    self.log("  Raw response packet:");
                    self.log(&hex_dump(&resp.raw));
                }
                self.hits.push(ProbeHit {
                    addr: [page, sub_addr],
                    value_bytes: resp.reply.value,
                    prefix: 0x00,
                    cmd_class: "mv7-lock",
                    is_known,
                    known_name: known_mv7_lock_name(page, sub_addr),
                });
            }
        }

        self.log(&format!(
            "  Page 0x{page:02X} (mv7-lock): {responded} addresses responded, {new_found} previously unknown."
        ));
        Ok(())
    }

    fn sweep_page_with_prefix(
        &mut self,
        page: u8,
        cmd: &[u8; 3],
        prefix: u8,
        class_label: &'static str,
    ) -> Result<()> {
        let mut responded = 0u32;
        let mut new_found = 0u32;

        for addr_lo in 0x00u8..=0xFF {
            let addr = [page, addr_lo];

            // The standard sweep reads FEAT_MIX at each prefix a model uses for
            // it (see the module docs); everything else at the class prefix.
            let prefixes: &[u8] = if class_label == "standard" && addr == [0x01, 0x86] {
                &[0x00, 0x01, 0x03]
            } else {
                std::slice::from_ref(&prefix)
            };

            for &effective_prefix in prefixes {
                match self.probe_address(cmd, addr, effective_prefix) {
                    Ok(Some(resp)) => {
                        responded += 1;
                        let is_known = known_name(addr).is_some();
                        if !is_known {
                            new_found += 1;
                        }
                        let name_tag = known_name(addr)
                            .map(|n| format!(" [{n}]"))
                            .unwrap_or_else(|| " *** NEW ***".to_string());
                        let val_hex = fmt_value_hex(&resp.reply.value);
                        self.log(&format!(
                            "  RESP  [{:02X} {:02X}]{}  prefix=0x{effective_prefix:02X}  value: [{}]  ({} bytes)",
                            addr[0], addr[1], name_tag, val_hex, resp.reply.value.len(),
                        ));
                        if !is_known {
                            self.log("  Raw response packet:");
                            self.log(&hex_dump(&resp.raw));
                        }
                        self.hits.push(ProbeHit {
                            addr,
                            value_bytes: resp.reply.value,
                            prefix: effective_prefix,
                            cmd_class: class_label,
                            is_known,
                            known_name: known_name(addr),
                        });
                    }
                    Ok(None) => {}
                    Err(e) => {
                        self.log(&format!("  ERROR [{:02X} {:02X}]: {e}", addr[0], addr[1]));
                        return Err(e);
                    }
                }
            }
        }

        self.log(&format!(
            "  Page 0x{page:02X} ({class_label}): {responded} addresses responded, {new_found} previously unknown."
        ));
        Ok(())
    }

    fn print_summary(&mut self) {
        let known_lines: Vec<String> = self
            .hits
            .iter()
            .filter(|h| h.is_known)
            .map(|h| {
                format!(
                    "  [{:02X} {:02X}]  {:32}  prefix=0x{:02X}  class={}  value: [{}]",
                    h.addr[0],
                    h.addr[1],
                    h.known_name.unwrap_or("?"),
                    h.prefix,
                    h.cmd_class,
                    fmt_value_hex(&h.value_bytes),
                )
            })
            .collect();

        let new_lines: Vec<String> = self
            .hits
            .iter()
            .filter(|h| !h.is_known)
            .map(|h| {
                format!(
                    "  [{:02X} {:02X}]  *** UNKNOWN ***  prefix=0x{:02X}  class={}  value: [{}]  {} bytes",
                    h.addr[0],
                    h.addr[1],
                    h.prefix,
                    h.cmd_class,
                    fmt_value_hex(&h.value_bytes),
                    h.value_bytes.len(),
                )
            })
            .collect();

        self.log("\n══════════════════════════════════════════════════════════════════════");
        self.log("SUMMARY — all responding addresses");
        self.log("══════════════════════════════════════════════════════════════════════");

        self.log(&format!(
            "\nKnown addresses that responded: {}",
            known_lines.len()
        ));
        for line in &known_lines {
            self.log(line);
        }

        self.log(&format!(
            "\nNEW / UNKNOWN addresses that responded: {}",
            new_lines.len()
        ));
        if new_lines.is_empty() {
            self.log("  (none found — all responsive addresses are already known)");
        } else {
            for line in &new_lines {
                self.log(line);
            }
            self.log("\n  ACTION: Add these addresses to protocol.rs as FEAT_* constants.");
        }

        if self.strays > 0 {
            self.log(&format!(
                "\nStray replies: {} (search the log for STRAY; each is listed under its own address)",
                self.strays
            ));
        }

        self.log("\n══════════════════════════════════════════════════════════════════════\n");
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    let api = HidApi::new().context("Failed to initialise hidapi")?;
    let pid: u16 = match cli.pid.as_deref() {
        Some(s) => {
            let s = s.trim_start_matches("0x").trim_start_matches("0X");
            let pid =
                u16::from_str_radix(s, 16).context("--pid must be a hex value, e.g. 0x1033")?;
            // The original MV7 (0x1012) would read the packets as garbage
            // command lines.
            if !SUPPORTED_PIDS.contains(&pid) {
                return Err(anyhow!(
                    "{pid:#06x} isn't a device the probe can read. It supports: {}",
                    pid_list(&SUPPORTED_PIDS)
                ));
            }
            pid
        }
        None => detect_pid(&api)?,
    };

    let device_label = match pid {
        PID_MVX2U => "MVX2U Gen 1",
        PID_MVX2U_GEN2 => "MVX2U Gen 2",
        PID_MV6 => "MV6",
        PID_MV6_GEN2 => "MV6 Gen 2",
        PID_MV7_PLUS => "MV7+",
        _ => "Unknown",
    };

    let specific_page: Option<u8> = cli
        .page
        .as_deref()
        .map(|s| {
            let s = s.trim_start_matches("0x").trim_start_matches("0X");
            u8::from_str_radix(s, 16).context("--page must be a hex byte, e.g. 0x03 or 03")
        })
        .transpose()?;

    let device = api.open(VID, pid).map_err(|e| {
        anyhow!(
            "Cannot open device (VID={:#06x} PID={:#06x} / {}): {e}\n\
            Hint: check that the udev rules are installed, or run with sudo.",
            VID,
            pid,
            device_label,
        )
    })?;
    device.set_blocking_mode(false).ok();
    // Held until `main()` returns.
    #[cfg(target_os = "linux")]
    let _held = hold_device(&device)?;
    discard_input(&device)?;

    let serial = device
        .get_serial_number_string()
        .ok()
        .flatten()
        .unwrap_or_else(|| "(unknown)".to_string());
    let product = device
        .get_product_string()
        .ok()
        .flatten()
        .unwrap_or_else(|| "(unknown)".to_string());

    let mut probe = Probe::new(device, cli.delay_ms);

    // Feature maps differ between firmware versions, so every result file names one.
    let mut identity = protocol::DeviceState::default();
    let seq = probe.next_seq();
    let firmware_get = protocol::cmd_get_firmware_version(seq);
    if let Some(resp) = probe.get(&firmware_get, protocol::FEAT_FIRMWARE)? {
        // A reply that doesn't decode leaves the version as "Unknown".
        let _ = protocol::apply_response(resp.reply.feat, &resp.reply.value, &mut identity);
    }

    let start_time = utc_timestamp();
    probe.log("══════════════════════════════════════════════════════════════════════");
    probe.log(&format!("Shure HID Feature Address Probe  —  {start_time}"));
    probe.log("══════════════════════════════════════════════════════════════════════");
    probe.log(&format!("Device : {product} ({device_label})"));
    probe.log(&format!("PID    : {pid:#06x}"));
    probe.log(&format!("Serial : {serial}"));
    probe.log(&format!("Firmware: {}", identity.firmware_version));
    probe.log(&format!("Output : {}", cli.output));
    probe.log(&format!("Delay  : {} ms between packets", cli.delay_ms));
    probe.log(&format!("Mix class sweep     : {}", cli.also_mix_class));
    probe.log(&format!("Lock class sweep    : {}", cli.also_lock_class));
    probe.log(&format!(
        "MV7+ lock class     : {}",
        cli.also_mv7_lock_class
    ));
    probe.log("Note   : READ-ONLY — only GET packets are sent. No settings changed.");

    let pages_to_sweep: Vec<u8> = match specific_page {
        Some(p) => vec![p],
        None => (0x00..=0x0F).collect(),
    };

    let start = Instant::now();

    for page in &pages_to_sweep {
        probe.sweep_page(*page)?;
        if cli.also_mix_class {
            probe.sweep_page_mix_class(*page)?;
        }
        if cli.also_lock_class {
            probe.sweep_page_lock_class(*page)?;
        }
        if cli.also_mv7_lock_class {
            probe.sweep_page_mv7_lock(*page)?;
        }
    }

    let elapsed = start.elapsed();
    probe.log(&format!(
        "\nSweep completed in {:.1}s",
        elapsed.as_secs_f64()
    ));

    probe.print_summary();

    fs::write(&cli.output, &probe.output_log)
        .with_context(|| format!("Failed to write results to '{}'", cli.output))?;

    println!("\nResults written to: {}", cli.output);
    Ok(())
}

/// The PID of the supported Shure device that is plugged in, when there is
/// exactly one model. Two of the same model share a PID, and the first is used.
fn detect_pid(api: &HidApi) -> Result<u16> {
    let mut pids: Vec<u16> = api
        .device_list()
        .filter(|d| d.vendor_id() == VID && SUPPORTED_PIDS.contains(&d.product_id()))
        .map(|d| d.product_id())
        .collect();
    pids.sort_unstable();
    pids.dedup();
    match pids.as_slice() {
        [pid] => Ok(*pid),
        [] => Err(anyhow!(
            "No supported Shure device found. Check the udev rules, or pass --pid."
        )),
        _ => Err(anyhow!(
            "Several Shure devices found ({}). Pass --pid to pick one.",
            pid_list(&pids)
        )),
    }
}

fn pid_list(pids: &[u16]) -> String {
    pids.iter()
        .map(|pid| format!("{pid:#06x}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The current time as `YYYY-MM-DD HH:MM:SS UTC`, for the results header. Probe
/// dates end up quoted as evidence, so the calendar is the real Gregorian one.
fn utc_timestamp() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let s = secs % 60;
    let m = (secs / 60) % 60;
    let h = (secs / 3600) % 24;
    let (year, month, day) = civil_date(secs / 86400);
    format!("{year:04}-{month:02}-{day:02} {h:02}:{m:02}:{s:02} UTC")
}

/// The Gregorian (year, month, day) of a count of days since 1970-01-01, by
/// Howard Hinnant's `civil_from_days` algorithm, counted in 400-year eras that
/// start on 1 March so the leap day falls at the end of each year.
fn civil_date(days_since_epoch: u64) -> (u64, u64, u64) {
    let days = days_since_epoch + 719_468; // days from 0000-03-01 to 1970-01-01
    let era = days / 146_097;
    let day_of_era = days % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = if month_from_march < 10 {
        month_from_march + 3
    } else {
        month_from_march - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    (year, month, day)
}
