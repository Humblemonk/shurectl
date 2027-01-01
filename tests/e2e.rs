//! End-to-end tests. Run with `cargo test --features qa --test e2e`.
//!
//! `scenarios` pipes every file in `tests/scenarios/` through the built binary's
//! `--qa` mode, once per model the file's header names and once per device mode
//! (a fake device, and demo mode with no device), so CI tests the same binary and
//! protocol an agent uses. `pty_smoke` starts the real TUI under a pseudo-terminal.
//!
//! A scenario file is JSON lines. The first is the header:
//! `{"scenario": "name", "models": "all" | ["mv6", ...], "modes": ["fake", "demo"], "size": [120, 40]}`
//! (`modes` and `size` are optional). Every other line is an input or an
//! `expect` line, as `.claude/skills/qa/SKILL.md` describes.
//!
//! A header with `"known_bug": "what is wrong"` records a bug that isn't fixed
//! yet: its `expect` lines state the intended behaviour, so the run must fail
//! an expectation. It fails the test once it passes, so whoever fixes the bug
//! removes the marker and the scenario becomes an ordinary regression test.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::Value;

const MODELS: [&str; 6] = ["mvx2u", "mvx2u-gen2", "mv6", "mv6-gen2", "mv7", "mv7plus"];
const MODES: [&str; 2] = ["fake", "demo"];

fn tests_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests")
}

struct Scenario {
    name: String,
    header: String,
    models: Vec<String>,
    modes: Vec<String>,
    /// Why the scenario is expected to fail, until the bug is fixed.
    known_bug: Option<String>,
    /// `(line number in the file, line)`, header excluded.
    lines: Vec<(usize, String)>,
}

/// The header's `models` or `modes`: all of them when left out or `"all"`. A
/// name that isn't one of `all`, or an empty list, would quietly never run.
fn string_list(value: &Value, all: &[&str], path: &Path) -> Vec<String> {
    let names: Vec<String> = match value {
        Value::Null => return all.iter().map(|s| s.to_string()).collect(),
        Value::String(every) if every == "all" => {
            return all.iter().map(|s| s.to_string()).collect();
        }
        Value::Array(items) => items
            .iter()
            .map(|item| item.as_str().unwrap_or_default().to_string())
            .collect(),
        other => panic!("{}: {other} isn't \"all\" or a list", path.display()),
    };
    assert!(!names.is_empty(), "{}: an empty list", path.display());
    for name in &names {
        assert!(
            all.contains(&name.as_str()),
            "{}: unknown name {name:?}, expected one of {all:?}",
            path.display()
        );
    }
    names
}

fn load_scenarios() -> Vec<Scenario> {
    let dir = tests_dir().join("scenarios");
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .collect();
    paths.sort();
    paths
        .iter()
        .map(|path| {
            let text = std::fs::read_to_string(path).expect("read scenario");
            let mut lines = text
                .lines()
                .enumerate()
                .map(|(i, line)| (i + 1, line.trim().to_string()))
                .filter(|(_, line)| !line.is_empty());
            let (_, header) = lines.next().unwrap_or_default();
            let parsed: Value = serde_json::from_str(&header)
                .unwrap_or_else(|e| panic!("{}: bad header: {e}", path.display()));
            let name = parsed["scenario"]
                .as_str()
                .unwrap_or_else(|| panic!("{}: the header needs \"scenario\"", path.display()))
                .to_string();
            let models = string_list(&parsed["models"], &MODELS, path);
            let lines: Vec<(usize, String)> = lines.collect();
            assert!(
                lines.iter().any(|(_, line)| line.contains("\"expect\"")),
                "{}: a scenario needs at least one expect line",
                path.display()
            );
            Scenario {
                name,
                header,
                models,
                modes: string_list(&parsed["modes"], &MODES, path),
                known_bug: parsed["known_bug"].as_str().map(String::from),
                lines,
            }
        })
        .collect()
}

/// One long-lived `shurectl --qa` process for a model and device mode.
struct Session {
    child: Child,
    /// Closed first on drop, so `--qa` sees the end of its input and exits
    /// cleanly, dropping its fake device (and with it the fake's lock file).
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

impl Session {
    fn start(model: &str, mode: &str) -> Self {
        let device_flag = if mode == "fake" {
            "--fake-device"
        } else {
            "--demo"
        };
        let mut child = Command::new(env!("CARGO_BIN_EXE_shurectl"))
            .args(["--qa", device_flag, model])
            .current_dir(tests_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("start shurectl --qa");
        let stdin = Some(child.stdin.take().expect("stdin"));
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        Self {
            child,
            stdin,
            stdout,
        }
    }

    fn send(&mut self, line: &str) -> Value {
        let stdin = self.stdin.as_mut().expect("stdin open until drop");
        writeln!(stdin, "{line}").expect("write to shurectl --qa");
        stdin.flush().expect("flush");
        let mut reply = String::new();
        self.stdout
            .read_line(&mut reply)
            .expect("read from shurectl --qa");
        serde_json::from_str(&reply).unwrap_or_else(|e| panic!("bad reply {reply:?}: {e}"))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        drop(self.stdin.take());
        // Killed only if it doesn't exit by itself: a kill skips its cleanup.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// What a failed line found: the failures, the screen and the packets.
fn describe_failure(
    scenario: &Scenario,
    model: &str,
    mode: &str,
    number: usize,
    line: &str,
    reply: &Value,
) -> String {
    let screen: Vec<&str> = reply["screen"]
        .as_array()
        .map(|rows| rows.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    format!(
        "{} [{model}, {mode}] line {number}: {line}\n  failures: {}\n  errors: {}\n  app: {}\n  packets since the previous line: {}\n  screen:\n{}\n",
        scenario.name,
        reply["failures"],
        reply["errors"],
        reply["app"],
        reply["packets"],
        screen.join("\n")
    )
}

#[test]
fn scenarios() {
    let scenarios = load_scenarios();
    assert!(!scenarios.is_empty(), "no scenarios in tests/scenarios");
    let mut failures = Vec::new();
    let mut runs = 0;
    for model in MODELS {
        for mode in MODES {
            let mut session: Option<Session> = None;
            for scenario in scenarios.iter().filter(|s| {
                s.models.iter().any(|m| m == model) && s.modes.iter().any(|m| m == mode)
            }) {
                let session = session.get_or_insert_with(|| Session::start(model, mode));
                runs += 1;
                session.send(r#"{"reset": true}"#);
                let header = session.send(&scenario.header);
                assert_eq!(
                    header["ok"],
                    Value::Bool(true),
                    "{}: bad header: {}",
                    scenario.name,
                    header["errors"]
                );
                let mut failed_expectation = false;
                for (number, line) in &scenario.lines {
                    let reply = session.send(line);
                    if reply["ok"] == Value::Bool(true) {
                        continue;
                    }
                    // A known bug may fail an expectation, never a line that
                    // doesn't run (an error, such as a refused packet).
                    let errors = reply["errors"].as_array().is_some_and(|e| !e.is_empty());
                    failed_expectation = !errors;
                    if errors || scenario.known_bug.is_none() {
                        failures.push(describe_failure(
                            scenario, model, mode, *number, line, &reply,
                        ));
                    }
                    break;
                }
                if let Some(bug) = &scenario.known_bug
                    && !failed_expectation
                {
                    failures.push(format!(
                        "{} [{model}, {mode}]: passes, but its header marks a known bug ({bug}). \
                         If the bug is fixed, remove \"known_bug\" from the header.\n",
                        scenario.name
                    ));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {runs} scenario runs failed:\n\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// Every scenario file has one row in `tests/scenarios/README.md`, and no row
/// names a missing file, so the scenario index stays in step with the files.
#[test]
fn every_scenario_is_listed_in_readme() {
    use std::collections::BTreeSet;

    let files: BTreeSet<String> = load_scenarios().into_iter().map(|s| s.name).collect();
    let readme = std::fs::read_to_string(tests_dir().join("scenarios").join("README.md"))
        .expect("read tests/scenarios/README.md");
    let mut listed = BTreeSet::new();
    let mut duplicates = Vec::new();
    for line in readme.lines() {
        let Some(rest) = line.strip_prefix("| `") else {
            continue;
        };
        let Some((name, _)) = rest.split_once("` |") else {
            continue;
        };
        if !listed.insert(name.to_string()) {
            duplicates.push(name.to_string());
        }
    }
    let missing: Vec<&String> = files.difference(&listed).collect();
    let stale: Vec<&String> = listed.difference(&files).collect();
    assert!(
        missing.is_empty() && stale.is_empty() && duplicates.is_empty(),
        "tests/scenarios/README.md out of sync with tests/scenarios/*.jsonl:\n  missing: {missing:?}\n  stale: {stale:?}\n  duplicates: {duplicates:?}"
    );
}

/// The only test of the real terminal path: start the TUI under a
/// pseudo-terminal, wait for its header, quit with `q`, and check that it
/// exits cleanly and leaves the alternate screen.
#[test]
fn pty_smoke() {
    use portable_pty::{CommandBuilder, PtySize, native_pty_system};

    let pty = native_pty_system()
        .openpty(PtySize {
            rows: 40,
            cols: 120,
            pixel_width: 0,
            pixel_height: 0,
        })
        .expect("open a pty");
    let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_shurectl"));
    command.args(["--demo", "mv7plus"]);
    command.env("TERM", "xterm-256color");
    let mut child = pty.slave.spawn_command(command).expect("spawn shurectl");
    drop(pty.slave);

    // Reads block, so a thread forwards output until the pty closes.
    let mut reader = pty.master.try_clone_reader().expect("pty reader");
    let (sender, output) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || sender.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut writer = pty.master.take_writer().expect("pty writer");

    let mut seen = Vec::new();
    let wait_for = |seen: &mut Vec<u8>, needle: &str| {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !String::from_utf8_lossy(seen).contains(needle) {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match output.recv_timeout(left) {
                Ok(chunk) => seen.extend(chunk),
                Err(_) => panic!(
                    "no {needle:?} within 10 s; output so far:\n{}",
                    String::from_utf8_lossy(seen)
                ),
            }
        }
    };
    // ConPTY asks for the cursor position at start and passes on no output
    // until a terminal answers.
    #[cfg(windows)]
    {
        wait_for(&mut seen, "\x1b[6n");
        writer.write_all(b"\x1b[1;1R").expect("answer cursor query");
        writer.flush().expect("flush");
    }
    wait_for(&mut seen, "DEMO");
    writer.write_all(b"q").expect("send q");
    writer.flush().expect("flush");
    // Leaving the alternate screen is the last thing the app draws.
    wait_for(&mut seen, "\x1b[?1049l");

    let status = child.wait().expect("wait for shurectl");
    assert!(status.success(), "exit status {status:?}");
}

/// A one-shot command whose reader closed stdout early (`--list | head -1`)
/// exits cleanly instead of panicking on the broken pipe.
#[test]
fn closed_stdout_is_not_a_panic() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_shurectl"))
        .arg("--list")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn shurectl");
    // Closed before it lists anything: it opens the HID device list first.
    drop(child.stdout.take());
    let output = child.wait_with_output().expect("wait for shurectl");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("panicked"), "{stderr}");
    assert!(
        output.status.success(),
        "exit status {:?}: {stderr}",
        output.status
    );
}
