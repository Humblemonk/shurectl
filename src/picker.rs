//! Device picker: the screen shown at startup when `--device` names none and
//! there are several supported devices connected, or none yet. With none it
//! waits, and `main.rs` opens one plugged in by itself when it is the only
//! one and it opened cleanly (`only_device()`).
//! A device refused as not genuine (`device::NOT_GENUINE`) is listed here
//! too, even alone, so its owner reads why instead of a failed readback.
//! This is its state and keys; `ui::draw_picker()` draws it, and `main.rs`
//! opens the device it returns.

use crossterm::event::{KeyCode, KeyModifiers};

use crate::protocol::DeviceModel;

/// One connected device, as read once when the picker lists it.
pub struct PickerRow {
    pub path: String,
    pub model: DeviceModel,
    /// The serial printed on the device, or the USB one when it couldn't be
    /// read; `None` when it has neither.
    pub serial: Option<String>,
    /// The user-set device name, on models that have one.
    pub name: Option<String>,
    /// Why the device couldn't be opened to read its labels, such as MOTIV
    /// holding it. Opening it may still work later, unless it is `not_genuine`.
    pub problem: Option<String>,
    /// Refused as not genuine (`device::NOT_GENUINE`, also its `problem`):
    /// it is never opened, and the picker says why under the devices.
    pub not_genuine: bool,
    /// Another shurectl was busy with it while its labels were read, so its
    /// name is missing (`LABELS_BUSY` says why). It still opens.
    pub busy: bool,
}

/// Why a `busy` row has no name, in the status bar when it is selected.
pub const LABELS_BUSY: &str =
    "Another shurectl was using it, so it wasn't read. Press r to rescan.";

pub struct Picker {
    pub rows: Vec<PickerRow>,
    pub selected: usize,
    pub status: String,
    pub status_is_error: bool,
    /// `status` says what is running now ("Opening …"), so it shows even
    /// while the selected row has a reason of its own to show.
    pub in_progress: bool,
}

/// What a key or click asks `main.rs` to do.
#[derive(Debug, PartialEq)]
pub enum Command {
    /// Open the device in this row.
    Open(usize),
    /// List the devices again.
    Rescan,
    Quit,
}

impl Picker {
    pub fn new(rows: Vec<PickerRow>) -> Self {
        let mut picker = Self {
            rows: Vec::new(),
            selected: 0,
            status: String::new(),
            status_is_error: false,
            in_progress: false,
        };
        picker.set_rows(rows);
        picker
    }

    /// Replace the rows after a rescan, keeping the selected device selected
    /// when it is still there.
    pub fn set_rows(&mut self, rows: Vec<PickerRow>) {
        self.selected = self
            .rows
            .get(self.selected)
            .and_then(|old| rows.iter().position(|row| row.path == old.path))
            // A refused device stays selected only while nothing else is
            // listed, so a device that can be opened shows its own status.
            .filter(|kept| !rows[*kept].not_genuine)
            .or_else(|| rows.iter().position(|row| !row.not_genuine))
            .unwrap_or(0);
        self.rows = rows;
        self.show_found();
    }

    /// Say how many devices are listed.
    fn show_found(&mut self) {
        let found = match self.rows.len() {
            0 => "Waiting for a Shure device…".to_string(),
            1 => "1 Shure device found.".to_string(),
            n => format!("{n} Shure devices found."),
        };
        self.set_ok(found);
    }

    /// Select row `index`. An error about the row selected before goes with
    /// it, so the status bar is about the one selected now.
    fn select(&mut self, index: usize) {
        if index != self.selected {
            self.selected = index;
            self.show_found();
        }
    }

    /// The row of the only device listed, when that device read its labels
    /// without a problem. `main.rs` asks after a scan that started
    /// with no devices listed, so a mic plugged in while the picker waits
    /// opens by itself, as a single device does at startup.
    /// Devices refused as not genuine don't count: the user has nothing to
    /// choose between.
    pub fn only_device(&self) -> Option<usize> {
        let mut openable = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| !row.not_genuine);
        match (openable.next(), openable.next()) {
            (Some((index, only)), None) if only.problem.is_none() => Some(index),
            _ => None,
        }
    }

    /// Whether no listed device can be opened: none is listed, or only ones
    /// refused as not genuine. `main.rs` then keeps watching for one plugged
    /// in, which opens by itself.
    pub fn is_waiting(&self) -> bool {
        self.rows.iter().all(|row| row.not_genuine)
    }

    fn set_status(&mut self, message: impl Into<String>, is_error: bool) {
        self.status = message.into();
        self.status_is_error = is_error;
        self.in_progress = false;
    }

    /// Say what `main.rs` is about to do, which takes up to a few seconds.
    pub fn set_in_progress(&mut self, message: impl Into<String>) {
        self.set_status(message, false);
        self.in_progress = true;
    }

    pub fn set_ok(&mut self, message: impl Into<String>) {
        self.set_status(message, false);
    }

    pub fn set_err(&mut self, message: impl Into<String>) {
        self.set_status(message, true);
    }

    /// The command a key asks for, after moving the selection.
    pub fn handle_key(&mut self, code: KeyCode, mods: KeyModifiers) -> Option<Command> {
        match code {
            KeyCode::Char('q') | KeyCode::Char('Q') => Some(Command::Quit),
            KeyCode::Char('c') if mods.contains(KeyModifiers::CONTROL) => Some(Command::Quit),
            // A letter held with Ctrl isn't that letter, as in the main screen.
            KeyCode::Char(_) if mods.contains(KeyModifiers::CONTROL) => None,
            KeyCode::Up | KeyCode::Char('k') => {
                self.select(self.selected.saturating_sub(1));
                None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.select((self.selected + 1).min(self.rows.len().saturating_sub(1)));
                None
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                (self.selected < self.rows.len()).then_some(Command::Open(self.selected))
            }
            KeyCode::Char('r') => Some(Command::Rescan),
            _ => None,
        }
    }

    /// A click on row `index` selects it; a click on the selected row opens
    /// it, as a click on a control does in the main screen.
    pub fn click(&mut self, index: usize) -> Option<Command> {
        if index >= self.rows.len() {
            return None;
        }
        if index == self.selected {
            return Some(Command::Open(index));
        }
        self.select(index);
        None
    }
}

/// Rows for tests and the golden renders: two devices, the second named.
#[cfg(test)]
pub fn sample_rows() -> Vec<PickerRow> {
    vec![
        PickerRow {
            path: "/dev/hidraw3".into(),
            model: DeviceModel::Mv7Plus,
            serial: Some("3EK26001276".into()),
            name: Some("Podcast mic".into()),
            problem: None,
            not_genuine: false,
            busy: false,
        },
        PickerRow {
            path: "/dev/hidraw5".into(),
            model: DeviceModel::Mvx2uGen2,
            serial: Some("4FA19000331".into()),
            name: None,
            problem: None,
            not_genuine: false,
            busy: false,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: KeyModifiers = KeyModifiers::NONE;

    /// Ctrl with a letter isn't that letter, except to quit.
    #[test]
    fn quit_and_rescan_keys() {
        let mut picker = Picker::new(Vec::new());
        for (letter, alone, with_ctrl) in [
            ('q', Some(Command::Quit), Some(Command::Quit)),
            ('c', None, Some(Command::Quit)),
            ('r', Some(Command::Rescan), None),
            ('j', None, None),
            ('k', None, None),
            (' ', None, None),
        ] {
            let key = KeyCode::Char(letter);
            assert_eq!(picker.handle_key(key, NONE), alone, "{letter}");
            let command = picker.handle_key(key, KeyModifiers::CONTROL);
            assert_eq!(command, with_ctrl, "Ctrl+{letter}");
        }
    }

    #[test]
    fn arrows_move_within_the_list_and_enter_opens() {
        let mut picker = Picker::new(sample_rows());
        assert_eq!(picker.handle_key(KeyCode::Up, NONE), None);
        assert_eq!(picker.selected, 0);
        picker.handle_key(KeyCode::Char('j'), NONE);
        picker.handle_key(KeyCode::Down, NONE);
        assert_eq!(picker.selected, 1);
        assert_eq!(
            picker.handle_key(KeyCode::Enter, NONE),
            Some(Command::Open(1))
        );
        picker.handle_key(KeyCode::Char('k'), NONE);
        assert_eq!(
            picker.handle_key(KeyCode::Char(' '), NONE),
            Some(Command::Open(0))
        );
    }

    #[test]
    fn a_click_selects_and_a_second_click_opens() {
        let mut picker = Picker::new(sample_rows());
        assert_eq!(picker.click(1), None);
        assert_eq!(picker.selected, 1);
        assert_eq!(picker.click(1), Some(Command::Open(1)));
        assert_eq!(picker.click(2), None);
        assert_eq!(picker.selected, 1);
    }

    /// Otherwise a genuine mic selected after a refused one reads as refused.
    #[test]
    fn an_error_goes_when_another_row_is_selected() {
        let moves: [fn(&mut Picker); 2] = [
            |picker| {
                picker.handle_key(KeyCode::Down, NONE);
            },
            |picker| {
                picker.click(1);
            },
        ];
        for select_next in moves {
            let mut picker = Picker::new(sample_rows());
            picker.set_err("Can't open: Permission denied.");
            // ↑ on the first row moves nothing, so its error stays.
            picker.handle_key(KeyCode::Up, NONE);
            assert!(picker.status_is_error);
            select_next(&mut picker);
            assert_eq!(picker.selected, 1);
            assert_eq!(picker.status, "2 Shure devices found.");
            assert!(!picker.status_is_error);
        }
    }

    #[test]
    fn an_empty_list_opens_nothing() {
        let mut picker = Picker::new(Vec::new());
        assert!(picker.status.contains("Waiting for a Shure device"));
        picker.handle_key(KeyCode::Down, NONE);
        assert_eq!(picker.selected, 0);
        assert_eq!(picker.handle_key(KeyCode::Enter, NONE), None);
    }

    #[test]
    fn only_a_single_device_that_opened_cleanly_opens_by_itself() {
        let mut picker = Picker::new(Vec::new());
        assert_eq!(picker.only_device(), None);
        picker.set_rows(sample_rows());
        assert_eq!(picker.only_device(), None);
        let mut rows: Vec<_> = sample_rows().into_iter().take(1).collect();
        picker.set_rows(rows);
        assert_eq!(picker.only_device(), Some(0));
        rows = sample_rows().into_iter().take(1).collect();
        rows[0].problem = Some("Cannot open /dev/hidraw3: device busy".into());
        picker.set_rows(rows);
        assert_eq!(picker.only_device(), None);
        // One whose labels another shurectl kept from being read still opens.
        rows = sample_rows().into_iter().take(1).collect();
        rows[0].name = None;
        rows[0].busy = true;
        picker.set_rows(rows);
        assert_eq!(picker.only_device(), Some(0));
        // A refused device beside it doesn't stop the only real one opening.
        rows = sample_rows();
        rows[0].problem = Some("Not genuine".into());
        rows[0].not_genuine = true;
        picker.set_rows(rows);
        assert_eq!(picker.only_device(), Some(1));
    }

    #[test]
    fn a_picker_with_only_refused_devices_still_waits() {
        let mut picker = Picker::new(Vec::new());
        assert!(picker.is_waiting());
        let mut rows = sample_rows();
        rows[0].not_genuine = true;
        picker.set_rows(rows);
        assert!(!picker.is_waiting());
        // The device that can be opened is selected, not the refused one.
        assert_eq!(picker.selected, 1);
        let mut rows: Vec<_> = sample_rows().into_iter().take(1).collect();
        rows[0].not_genuine = true;
        picker.set_rows(rows);
        assert!(picker.is_waiting());
    }

    #[test]
    fn a_rescan_keeps_the_selected_device() {
        let mut picker = Picker::new(sample_rows());
        picker.selected = 1;
        picker.set_err("Cannot open device");
        let mut rows = sample_rows();
        rows.reverse();
        picker.set_rows(rows);
        assert_eq!(picker.rows[picker.selected].path, "/dev/hidraw5");
        assert!(!picker.status_is_error);
        picker.set_rows(sample_rows().into_iter().take(1).collect());
        assert_eq!(picker.selected, 0);
    }
}
