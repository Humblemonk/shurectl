//! Mouse hit testing for the most recently rendered frame.
//!
//! Rendering registers visible regions; input selects a target and translates it
//! into the same key action used by the keyboard. No device writes live here.

use crossterm::event::{KeyCode, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};

use crate::app::{App, Focus, Tab};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Target {
    Tab(Tab),
    Control(Focus),
    /// One option of a segmented strip or option card, such as Manual in Input
    /// Mode or Heavy on the Compressor card: the control, and how many Enter
    /// presses take its active option to this one (0 for the active option).
    Pill(Focus, usize),
    /// A specific preset action, rather than the whole actions row.
    PresetAction(usize, KeyCode),
    /// The preset load box: its Load and Cancel buttons, and the rest of it,
    /// where a click does nothing.
    LoadButton,
    CancelButton,
    LoadBox,
    /// The header's firmware update badge: a click opens the firmware notice,
    /// as `u` does.
    FirmwareBadge,
}

#[derive(Default)]
pub struct HitMap {
    regions: Vec<(Rect, Target)>,
}

impl HitMap {
    pub fn add(&mut self, area: Rect, target: Target) {
        if !area.is_empty() {
            self.regions.push((area, target));
        }
    }

    pub fn control(&mut self, area: Rect, focus: Focus) {
        self.add(area, Target::Control(focus));
    }

    /// Every click region, in drawing order, for `--qa` hitmap queries.
    #[cfg(any(test, feature = "qa"))]
    pub fn regions(&self) -> &[(Rect, Target)] {
        &self.regions
    }

    /// Whether `focus` is drawn as a segmented strip or option card, with a
    /// `Target::Pill` per option.
    pub fn has_pills(&self, focus: Focus) -> bool {
        self.regions
            .iter()
            .any(|&(_, target)| matches!(target, Target::Pill(found, _) if found == focus))
    }

    pub fn target_at(&self, column: u16, row: u16) -> Option<Target> {
        // Later, more specific regions (e.g. an EQ band's enable row) win.
        self.regions
            .iter()
            .rev()
            .find(|(area, _)| area.contains(Position::new(column, row)))
            .map(|(_, target)| *target)
    }
}

/// Returns a key to dispatch through handle_key after updating UI-only state.
/// A click focuses an unselected control without activating it. Clicking an
/// already-focused control activates it, including focus set by the keyboard.
/// Preset actions share one row focus, so Save and Delete fire only on a second
/// click on that same button; a first click on Delete never follows Load. Load
/// fires on the first click, because it only opens the load box. In the box,
/// its Load button loads, a click elsewhere in it does nothing, and a click
/// outside it or on Cancel cancels. The box keeps its buttons clear of the
/// preset's Load button, so a double-click can't load unseen changes.
/// A click on an option of a focused segmented strip (Input Mode, Tone Mode,
/// Mic Preset, the Auto Level rows) or option card (Compressor, HPF, Reverb
/// Type, the MV7's EQ) selects that option; a click on the active one, or
/// elsewhere on the strip or card, does nothing.
/// Wheel events still focus and adjust immediately.
/// Clicking outside an edited name cancels via Esc, consuming that click.
/// Any click cancels a pending factory reset the same way, so confirming stays
/// keyboard-only and a double-click on the button can never erase the device.
/// Help stays keyboard-only, preventing click-through. A click anywhere
/// closes the firmware notice, and does nothing else.
pub fn handle_mouse(app: &mut App, event: MouseEvent, hits: &HitMap) -> Option<KeyCode> {
    let left_click = event.kind == MouseEventKind::Down(MouseButton::Left);
    if app.confirming_factory_reset {
        return left_click.then_some(KeyCode::Esc);
    }
    if app.confirming_preset_load.is_some() {
        if !left_click {
            return None;
        }
        return match hits.target_at(event.column, event.row) {
            Some(Target::LoadButton) => Some(KeyCode::Enter),
            Some(Target::LoadBox) => None,
            Some(
                Target::CancelButton
                | Target::Tab(_)
                | Target::Control(_)
                | Target::Pill(..)
                | Target::PresetAction(..)
                | Target::FirmwareBadge,
            )
            | None => Some(KeyCode::Esc),
        };
    }
    if app.help_visible {
        return None;
    }
    if app.firmware_notice_open() {
        return left_click.then_some(KeyCode::Esc);
    }
    if app.editing_name() {
        let name_field = if app.editing_device_name {
            Focus::DeviceName
        } else {
            Focus::PresetName(app.editing_preset_index)
        };
        let outside_name =
            hits.target_at(event.column, event.row) != Some(Target::Control(name_field));
        return (left_click && outside_name).then_some(KeyCode::Esc);
    }
    let key = match event.kind {
        MouseEventKind::Down(MouseButton::Left) => KeyCode::Enter,
        MouseEventKind::ScrollUp => KeyCode::Right,
        MouseEventKind::ScrollDown => KeyCode::Left,
        MouseEventKind::Down(MouseButton::Right | MouseButton::Middle)
        | MouseEventKind::Up(_)
        | MouseEventKind::Drag(_)
        | MouseEventKind::Moved
        | MouseEventKind::ScrollLeft
        | MouseEventKind::ScrollRight => return None,
    };
    let armed_preset_action = app.armed_preset_action.take();
    let target = hits.target_at(event.column, event.row)?;
    match target {
        Target::Tab(tab) => {
            if key == KeyCode::Enter {
                app.select_tab(tab);
            }
            None
        }
        Target::Control(focus) | Target::Pill(focus, _) => {
            if app.is_tab_locked(app.active_tab) {
                return None;
            }
            let already_focused = app.focus == focus;
            app.focus = focus;
            if let Focus::EqGain(band) | Focus::EqBandEnable(band) = focus {
                app.eq_selected_band = band;
            }
            if key != KeyCode::Enter {
                return Some(key);
            }
            if !already_focused {
                return None;
            }
            // A focused strip or card changes only on a click on one of its
            // options, so a click on its label, hint or border can't cycle it.
            if let Target::Pill(_, presses) = target {
                app.pill_presses = Some(presses);
            } else if hits.has_pills(focus) {
                return None;
            }
            Some(key)
        }
        Target::PresetAction(index, action) => {
            if key != KeyCode::Enter || app.active_tab != Tab::Presets {
                return None;
            }
            let armed = app.focus == Focus::PresetActions(index)
                && armed_preset_action == Some((index, action));
            app.focus = Focus::PresetActions(index);
            if action == KeyCode::Enter {
                return Some(action);
            }
            if !armed {
                app.armed_preset_action = Some((index, action));
            }
            armed.then_some(action)
        }
        Target::FirmwareBadge => (key == KeyCode::Enter).then_some(KeyCode::Char('u')),
        // Only drawn while the load box is open, which returned above.
        Target::LoadButton | Target::CancelButton | Target::LoadBox => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::DeviceAction;
    use crate::presets::PresetSlot;
    use crate::protocol::{
        DeviceModel, InputMode, LedBehavior, LedLiveTheme, LedPulsingTheme, LedSolidTheme,
    };
    use crossterm::event::KeyModifiers;
    use ratatui::{Terminal, backend::TestBackend, buffer::Buffer};
    use std::ops::Range;

    const MODELS: [DeviceModel; 6] = [
        DeviceModel::Mvx2u,
        DeviceModel::Mvx2uGen2,
        DeviceModel::Mv6,
        DeviceModel::Mv6Gen2,
        DeviceModel::Mv7,
        DeviceModel::Mv7Plus,
    ];

    fn render(app: &App, width: u16, height: u16) -> HitMap {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut hits = HitMap::default();
        terminal
            .draw(|frame| hits = crate::ui::draw(frame, app))
            .unwrap();
        hits
    }

    fn event_at(hits: &HitMap, target: Target, kind: MouseEventKind) -> MouseEvent {
        for (area, _) in hits
            .regions
            .iter()
            .filter(|(_, candidate)| *candidate == target)
        {
            for row in area.y..area.bottom() {
                for column in area.x..area.right() {
                    if hits.target_at(column, row) == Some(target) {
                        return MouseEvent {
                            kind,
                            column,
                            row,
                            modifiers: KeyModifiers::NONE,
                        };
                    }
                }
            }
        }
        panic!("missing visible target: {target:?}");
    }

    fn dispatch(
        app: &mut App,
        hits: &HitMap,
        target: Target,
        kind: MouseEventKind,
    ) -> Option<DeviceAction> {
        let event = event_at(hits, target, kind);
        handle_mouse(app, event, hits)
            .and_then(|key| crate::handle_key(app, key, KeyModifiers::NONE))
    }

    fn click(app: &mut App, hits: &HitMap, target: Target) -> Option<DeviceAction> {
        dispatch(app, hits, target, MouseEventKind::Down(MouseButton::Left))
    }

    /// Check actual rendered cells, independently of the registered rectangles.
    fn assert_label_target(app: &App, label: &str, target: Target, tab_row_only: bool) {
        let mut terminal = Terminal::new(TestBackend::new(120, 50)).unwrap();
        let mut hits = HitMap::default();
        terminal
            .draw(|frame| hits = crate::ui::draw(frame, app))
            .unwrap();
        // Row 0 is the header, row 1 the tabs, and the tab content starts below.
        let rows = if tab_row_only { 1..2 } else { 2..50 };
        let Some((column, row)) = find_label(terminal.backend().buffer(), label, rows) else {
            panic!("label not rendered: {label}");
        };
        for offset in 0..label.len() as u16 {
            assert_eq!(
                hits.target_at(column + offset, row),
                Some(target),
                "{label}"
            );
        }
    }

    /// The first cell where `label` is rendered within `rows`.
    fn find_label(buffer: &Buffer, label: &str, rows: Range<u16>) -> Option<(u16, u16)> {
        let last_column = buffer.area.width.saturating_sub(label.len() as u16);
        rows.flat_map(|row| (0..last_column).map(move |column| (column, row)))
            .find(|&(column, row)| {
                label.chars().enumerate().all(|(offset, ch)| {
                    buffer[(column + offset as u16, row)].symbol() == ch.to_string()
                })
            })
    }

    /// The `index`-th option of `focus`'s segmented strip, in drawn order:
    /// where it is, and the Enter presses it stands for.
    fn pill(hits: &HitMap, focus: Focus, index: usize) -> Option<(Rect, usize)> {
        hits.regions
            .iter()
            .filter_map(|&(area, target)| match target {
                Target::Pill(found, presses) if found == focus => Some((area, presses)),
                Target::Pill(..)
                | Target::Tab(_)
                | Target::Control(_)
                | Target::PresetAction(..)
                | Target::LoadButton
                | Target::CancelButton
                | Target::LoadBox
                | Target::FirmwareBadge => None,
            })
            .nth(index)
    }

    /// A click on an option of a focused segmented strip or option card
    /// selects that option with one write, whichever it is (Enter only cycles
    /// to the next), and a click on the active option, or elsewhere on it,
    /// sends nothing. Every strip and card on every model.
    #[test]
    fn a_click_on_an_option_selects_it() {
        let strips = [
            (Tab::Main, Focus::Mode),
            (Tab::Main, Focus::AutoPosition),
            (Tab::Main, Focus::AutoTone),
            (Tab::Main, Focus::AutoGain),
            (Tab::Main, Focus::AdaptationRate),
            (Tab::Main, Focus::MicPreset),
            (Tab::Eq, Focus::ToneMode),
            // Cards with one row per option.
            (Tab::Dynamics, Focus::Compressor),
            (Tab::Dynamics, Focus::Hpf),
            (Tab::Reverb, Focus::ReverbPreset),
            (Tab::Eq, Focus::EqPreset),
        ];
        let mut clicked = 0;
        for model in MODELS {
            for mode in [InputMode::Manual, InputMode::Auto] {
                for (tab, focus) in strips {
                    for index in 0.. {
                        let mut app = App {
                            device_model: model,
                            active_tab: tab,
                            focus,
                            ..App::default()
                        };
                        app.device_state.mode = mode;
                        // A hidden or locked tab can't be shown or clicked.
                        if app.is_tab_locked(tab) {
                            break;
                        }
                        let hits = render(&app, 120, 40);
                        let Some((area, presses)) = pill(&hits, focus, index) else {
                            break;
                        };
                        let event = MouseEvent {
                            kind: MouseEventKind::Down(MouseButton::Left),
                            column: area.x,
                            row: area.y,
                            modifiers: KeyModifiers::NONE,
                        };
                        let label = format!("{model:?} {mode:?} {focus:?} option {index}");
                        let action = handle_mouse(&mut app, event, &hits)
                            .and_then(|key| crate::handle_key(&mut app, key, KeyModifiers::NONE));
                        assert_eq!(action.is_some(), presses > 0, "{label}");
                        let after = render(&app, 120, 40);
                        assert_eq!(pill(&after, focus, index).map(|p| p.1), Some(0), "{label}");
                        // A near miss on the focused strip (its label, hint or
                        // border) changes nothing.
                        let miss = after
                            .regions
                            .iter()
                            .filter(|(_, target)| *target == Target::Control(focus))
                            .flat_map(|(area, _)| area.positions())
                            .find(|p| after.target_at(p.x, p.y) == Some(Target::Control(focus)));
                        if let Some(miss) = miss.filter(|_| app.focus == focus) {
                            let event = MouseEvent {
                                column: miss.x,
                                row: miss.y,
                                ..event
                            };
                            let action = handle_mouse(&mut app, event, &after).and_then(|key| {
                                crate::handle_key(&mut app, key, KeyModifiers::NONE)
                            });
                            assert!(action.is_none(), "{label}: near miss");
                        }
                        clicked += 1;
                    }
                }
            }
        }
        // Mode on every model in both modes, and HPF's three, at least.
        assert!(clicked > 6 * 2 * 2 + 3, "{clicked}");
    }

    #[test]
    fn monitor_level_rows_focus_their_own_level() {
        for model in MODELS.into_iter().filter(DeviceModel::has_playback_mix) {
            for mode in [InputMode::Manual, InputMode::Auto] {
                let mut app = App {
                    device_model: model,
                    ..App::default()
                };
                app.device_state.mode = mode;
                assert_label_target(
                    &app,
                    "Monitor Mix",
                    Target::Control(Focus::MonitorMix),
                    false,
                );
                assert_label_target(&app, "Mic Level", Target::Control(Focus::MonitorMix), false);
                assert_label_target(
                    &app,
                    "Playback Level",
                    Target::Control(Focus::PlaybackMix),
                    false,
                );
            }
        }
    }

    /// Short terminals squash the Monitor Mix block; each level label must
    /// still focus its own level, and the bottom border the last one shown.
    #[test]
    fn monitor_level_targets_follow_rendered_rows_at_any_height() {
        for model in MODELS.into_iter().filter(DeviceModel::has_playback_mix) {
            for mode in [InputMode::Manual, InputMode::Auto] {
                let mut app = App {
                    device_model: model,
                    ..App::default()
                };
                app.device_state.mode = mode;
                for height in 16..=50 {
                    let mut terminal = Terminal::new(TestBackend::new(120, height)).unwrap();
                    let mut hits = HitMap::default();
                    terminal
                        .draw(|frame| hits = crate::ui::draw(frame, &app))
                        .unwrap();
                    let buffer = terminal.backend().buffer();
                    let mut last_row = None;
                    for (label, focus) in [
                        ("Mic Level", Focus::MonitorMix),
                        ("Playback Level", Focus::PlaybackMix),
                    ] {
                        if let Some((column, row)) = find_label(buffer, label, 6..height) {
                            let target = Some(Target::Control(focus));
                            let context = format!("{model:?} {mode:?} height {height}: {label}");
                            assert_eq!(hits.target_at(column, row), target, "{context}");
                            last_row = Some((column, row, target, context));
                        }
                    }
                    if let Some((column, row, target, context)) = last_row {
                        // The block's bottom-left corner, two cells left of the label.
                        if buffer[(column - 2, row + 1)].symbol() == "╰" {
                            assert_eq!(hits.target_at(column, row + 1), target, "{context} border");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn hit_regions_align_with_rendered_labels_including_tabs_after_lock_icons() {
        for model in MODELS {
            let app = App {
                device_model: model,
                ..App::default()
            };
            for tab in Tab::ALL {
                if !app.is_tab_hidden(tab) {
                    assert_label_target(&app, tab.title().trim(), Target::Tab(tab), true);
                }
            }
        }
        let mut app = App {
            active_tab: Tab::Presets,
            ..App::default()
        };
        app.presets[0] = Some(PresetSlot::from_device_state(
            "Mouse test",
            &app.device_state,
            app.device_model,
        ));
        for (label, key) in [
            ("Load", KeyCode::Enter),
            ("Save", KeyCode::Char('s')),
            ("Delete", KeyCode::Char('d')),
        ] {
            assert_label_target(&app, label, Target::PresetAction(0, key), false);
        }
        app.active_tab = Tab::Eq;
        app.device_state.mode = InputMode::Manual;
        assert_label_target(&app, "On:", Target::Control(Focus::EqBandEnable(0)), false);
        app.active_tab = Tab::Info;
        app.device_model = DeviceModel::Mv7Plus;
        assert_label_target(
            &app,
            "Factory Reset",
            Target::Control(Focus::FactoryReset),
            false,
        );
    }

    #[test]
    fn hit_testing_uses_exclusive_edges_and_specific_regions() {
        let mut hits = HitMap::default();
        hits.control(Rect::new(2, 3, 10, 4), Focus::Gain);
        hits.control(Rect::new(2, 4, 10, 1), Focus::Mute);
        hits.control(Rect::new(2, 3, 0, 4), Focus::Mode);
        assert_eq!(hits.target_at(2, 3), Some(Target::Control(Focus::Gain)));
        assert_eq!(hits.target_at(11, 4), Some(Target::Control(Focus::Mute)));
        assert_eq!(hits.target_at(12, 4), None);
        assert_eq!(hits.target_at(2, 7), None);
        assert_eq!(hits.target_at(1, 3), None);
    }

    #[test]
    fn tab_clicks_respect_hidden_and_locked_tabs_for_every_model() {
        for model in MODELS {
            for mode in [InputMode::Manual, InputMode::Auto] {
                let mut app = App {
                    device_model: model,
                    ..App::default()
                };
                app.device_state.mode = mode;
                let hits = render(&app, 120, 40);
                for tab in Tab::ALL {
                    if app.is_tab_hidden(tab) {
                        assert!(
                            !hits
                                .regions
                                .iter()
                                .any(|(_, target)| *target == Target::Tab(tab))
                        );
                        continue;
                    }
                    let previous = app.active_tab;
                    let locked = app.is_tab_locked(tab);
                    assert!(click(&mut app, &hits, Target::Tab(tab)).is_none());
                    assert_eq!(app.active_tab, if locked { previous } else { tab });
                }
            }
        }
    }

    #[test]
    fn clicking_the_active_tab_keeps_focus() {
        let mut app = App {
            active_tab: Tab::Presets,
            focus: Focus::PresetActions(2),
            ..App::default()
        };
        let hits = render(&app, 120, 40);
        assert!(click(&mut app, &hits, Target::Tab(Tab::Presets)).is_none());
        assert_eq!(app.active_tab, Tab::Presets);
        assert_eq!(app.focus, Focus::PresetActions(2));
        click(&mut app, &hits, Target::Tab(Tab::Main));
        assert_eq!(app.active_tab, Tab::Main);
        assert_eq!(app.focus, Focus::Mode);
    }

    #[test]
    fn every_keyboard_control_has_a_mouse_target() {
        for model in MODELS {
            for mode in [InputMode::Manual, InputMode::Auto] {
                let mut app = App {
                    device_model: model,
                    ..App::default()
                };
                app.device_state.mode = mode;
                for tab in Tab::ALL {
                    if app.is_tab_locked(tab) || (tab == Tab::Info && !app.supports_factory_reset())
                    {
                        continue;
                    }
                    app.select_tab(tab);
                    let hits = render(&app, 160, 50);
                    let first = app.focus;
                    for step in 0..100 {
                        let target = match app.focus {
                            Focus::PresetActions(index) => {
                                Target::PresetAction(index, KeyCode::Char('s'))
                            }
                            focus => Target::Control(focus),
                        };
                        event_at(&hits, target, MouseEventKind::Moved);
                        app.focus_next();
                        if app.focus == first {
                            break;
                        }
                        assert!(step < 99, "focus didn't wrap: {model:?} {mode:?} {tab:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn first_click_highlights_like_keyboard_navigation_without_changing_mode() {
        for model in MODELS {
            let mut app = App {
                device_model: model,
                ..App::default()
            };
            app.device_state.mode = InputMode::Manual;
            app.select_tab(Tab::Main);
            while app.focus != Focus::Mode {
                app.focus_prev();
            }
            let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
            // Compare the frames drawn, not the backend's buffer, which keeps
            // stale cells behind wide symbols. Cloned for after the next draw.
            let keyboard_frame = terminal
                .draw(|frame| {
                    crate::ui::draw(frame, &app);
                })
                .unwrap()
                .buffer
                .clone();
            app.focus_next();
            let hits = render(&app, 120, 40);
            assert!(click(&mut app, &hits, Target::Control(Focus::Mode)).is_none());
            assert_eq!(app.focus, Focus::Mode);
            assert_eq!(app.device_state.mode, InputMode::Manual);
            let clicked_frame = terminal
                .draw(|frame| {
                    crate::ui::draw(frame, &app);
                })
                .unwrap();
            assert_eq!(clicked_frame.buffer, &keyboard_frame);
            // Focused, the strip changes only on a click on one of its options.
            assert!(click(&mut app, &hits, Target::Control(Focus::Mode)).is_none());
            assert!(matches!(
                click(&mut app, &hits, Target::Pill(Focus::Mode, 1)),
                Some(DeviceAction::SetMode(InputMode::Auto))
            ));
        }
    }

    #[test]
    fn keyboard_focused_control_activates_on_click_and_refocusing_is_safe() {
        let mut app = App::default();
        app.focus_next();
        assert_eq!(app.focus, Focus::Mute);
        let hits = render(&app, 120, 40);
        assert!(matches!(
            click(&mut app, &hits, Target::Control(Focus::Mute)),
            Some(DeviceAction::SetMute(true))
        ));
        app.focus_next();
        assert!(click(&mut app, &hits, Target::Control(Focus::Mute)).is_none());
        assert!(app.device_state.muted);
        assert!(matches!(
            click(&mut app, &hits, Target::Control(Focus::Mute)),
            Some(DeviceAction::SetMute(false))
        ));
    }

    #[test]
    fn clicks_toggle_and_wheel_adjusts_without_changing_keyboard_steps() {
        for model in MODELS {
            let mut app = App {
                device_model: model,
                ..App::default()
            };
            app.device_state.mode = InputMode::Manual;
            app.device_state.gain_tenths = 0;
            let hits = render(&app, 120, 40);
            assert!(click(&mut app, &hits, Target::Control(Focus::Mute)).is_none());
            assert_eq!(app.focus, Focus::Mute);
            assert!(!app.device_state.muted);
            assert!(matches!(
                click(&mut app, &hits, Target::Control(Focus::Mute)),
                Some(DeviceAction::SetMute(true))
            ));
            assert!(click(&mut app, &hits, Target::Control(Focus::Gain)).is_none());
            assert_eq!(app.device_state.gain_tenths, 0);
            assert!(matches!(
                dispatch(
                    &mut app,
                    &hits,
                    Target::Control(Focus::Gain),
                    MouseEventKind::ScrollUp
                ),
                Some(DeviceAction::SetGain(_))
            ));
            assert_eq!(app.device_state.gain_tenths, model.gain_step_tenths());
            dispatch(
                &mut app,
                &hits,
                Target::Control(Focus::Gain),
                MouseEventKind::ScrollDown,
            );
            assert_eq!(app.device_state.gain_tenths, 0);
            app.device_state.mv6_gain_locked = true;
            app.set_ok("Mic Level → 1%");
            let action = dispatch(
                &mut app,
                &hits,
                Target::Control(Focus::Gain),
                MouseEventKind::ScrollUp,
            );
            if model.has_gain_lock() {
                assert!(action.is_none());
                assert_eq!(app.device_state.gain_tenths, 0);
                assert!(app.status_is_error);
                assert_eq!(
                    app.status_message,
                    "Gain is locked — turn Gain Lock off first."
                );
            } else {
                assert!(matches!(action, Some(DeviceAction::SetGain(_))));
                assert_eq!(app.device_state.gain_tenths, model.gain_step_tenths());
            }
        }
    }

    #[test]
    fn eq_band_click_updates_selection_and_enable_row_wins() {
        for model in [DeviceModel::Mvx2u, DeviceModel::Mvx2uGen2] {
            let mut app = App {
                device_model: model,
                ..App::default()
            };
            app.device_state.mode = InputMode::Manual;
            app.select_tab(Tab::Eq);
            let hits = render(&app, 120, 40);
            click(&mut app, &hits, Target::Control(Focus::EqGain(3)));
            assert_eq!(app.eq_selected_band, 3);
            assert_eq!(app.focus, Focus::EqGain(3));
            assert!(matches!(
                dispatch(
                    &mut app,
                    &hits,
                    Target::Control(Focus::EqGain(3)),
                    MouseEventKind::ScrollUp
                ),
                Some(DeviceAction::SetEqBandGain(3, _))
            ));
            if model == DeviceModel::Mvx2u {
                let enabled = app.device_state.eq_bands[1].enabled;
                assert!(click(&mut app, &hits, Target::Control(Focus::EqBandEnable(1))).is_none());
                assert_eq!(app.focus, Focus::EqBandEnable(1));
                assert_eq!(app.eq_selected_band, 1);
                assert_eq!(app.device_state.eq_bands[1].enabled, enabled);
                assert!(matches!(
                    click(&mut app, &hits, Target::Control(Focus::EqBandEnable(1))),
                    Some(DeviceAction::SetEqBandEnable(1, _))
                ));
                assert_eq!(app.eq_selected_band, 1);
            }
        }
    }

    #[test]
    fn preset_load_box_buttons_and_a_double_click() {
        let left = MouseEventKind::Down(MouseButton::Left);
        for (width, height) in [(80, 24), (120, 40), (120, 50)] {
            for slot in 0..crate::presets::PRESET_COUNT {
                let mut app = App {
                    active_tab: Tab::Presets,
                    ..App::default()
                };
                app.presets[slot] = Some(PresetSlot::from_device_state(
                    "Test",
                    &app.device_state,
                    app.device_model,
                ));
                let hits = render(&app, width, height);
                let load = event_at(&hits, Target::PresetAction(slot, KeyCode::Enter), left);
                // A double-click on the preset's Load button: the second click
                // lands on the open box, never on its Load button.
                let opened = handle_mouse(&mut app, load, &hits)
                    .and_then(|key| crate::handle_key(&mut app, key, KeyModifiers::NONE));
                assert!(opened.is_none());
                assert_eq!(app.confirming_preset_load, Some(slot));
                let box_hits = render(&app, width, height);
                assert_ne!(
                    box_hits.target_at(load.column, load.row),
                    Some(Target::LoadButton),
                    "{width}x{height} slot {slot}"
                );
                let second = handle_mouse(&mut app, load, &box_hits)
                    .and_then(|key| crate::handle_key(&mut app, key, KeyModifiers::NONE));
                assert!(second.is_none(), "{width}x{height} slot {slot}");

                // The box's text does nothing; Cancel cancels.
                app.confirming_preset_load = Some(slot);
                assert!(click(&mut app, &box_hits, Target::LoadBox).is_none());
                assert_eq!(app.confirming_preset_load, Some(slot));
                assert!(click(&mut app, &box_hits, Target::CancelButton).is_none());
                assert_eq!(app.confirming_preset_load, None);
                assert_eq!(app.status_message, "Preset load cancelled.");
            }
        }
    }

    #[test]
    fn preset_actions_have_separate_targets_and_rename_blocks_click_through() {
        let mut app = App {
            active_tab: Tab::Presets,
            ..App::default()
        };
        app.presets[0] = Some(PresetSlot::from_device_state(
            "Test",
            &app.device_state,
            app.device_model,
        ));
        let hits = render(&app, 120, 40);
        // Load opens the load box on the first click; its Load button loads.
        assert!(click(&mut app, &hits, Target::PresetAction(0, KeyCode::Enter)).is_none());
        assert_eq!(app.focus, Focus::PresetActions(0));
        assert_eq!(app.confirming_preset_load, Some(0));
        let box_hits = render(&app, 120, 40);
        assert!(matches!(
            click(&mut app, &box_hits, Target::LoadButton),
            Some(DeviceAction::LoadPreset(0))
        ));
        assert_eq!(app.confirming_preset_load, None);
        app.focus = Focus::PresetName(0);
        assert!(click(&mut app, &hits, Target::PresetAction(0, KeyCode::Char('s'))).is_none());
        assert_eq!(app.focus, Focus::PresetActions(0));
        assert!(matches!(
            click(&mut app, &hits, Target::PresetAction(0, KeyCode::Char('s'))),
            Some(DeviceAction::SavePreset(0))
        ));
        app.focus = Focus::PresetName(0);
        assert!(click(&mut app, &hits, Target::PresetAction(0, KeyCode::Char('d'))).is_none());
        assert_eq!(app.focus, Focus::PresetActions(0));
        assert!(matches!(
            click(&mut app, &hits, Target::PresetAction(0, KeyCode::Char('d'))),
            Some(DeviceAction::DeletePreset(0))
        ));
        assert!(click(&mut app, &hits, Target::PresetAction(1, KeyCode::Char('s'))).is_none());
        assert_eq!(app.focus, Focus::PresetActions(1));
        assert!(matches!(
            click(&mut app, &hits, Target::PresetAction(1, KeyCode::Char('s'))),
            Some(DeviceAction::SavePreset(1))
        ));
        click(&mut app, &hits, Target::Control(Focus::PresetName(0)));
        assert!(!app.editing_preset_name);
        assert_eq!(app.focus, Focus::PresetName(0));
        click(&mut app, &hits, Target::Control(Focus::PresetName(0)));
        assert!(app.editing_preset_name);
        assert!(click(&mut app, &hits, Target::PresetAction(0, KeyCode::Char('d'))).is_none());
        assert!(!app.editing_preset_name);
        assert!(app.presets[0].is_some());
        assert_eq!(app.focus, Focus::PresetName(0));
    }

    fn editing_preset() -> App {
        let mut app = App {
            active_tab: Tab::Presets,
            focus: Focus::PresetName(0),
            ..App::default()
        };
        app.presets[0] = Some(PresetSlot::from_device_state(
            "Test",
            &app.device_state,
            app.device_model,
        ));
        app.presets[1] = Some(PresetSlot::from_device_state(
            "Other",
            &app.device_state,
            app.device_model,
        ));
        for key in [KeyCode::Enter, KeyCode::Backspace, KeyCode::Char('X')] {
            assert!(crate::handle_key(&mut app, key, KeyModifiers::NONE).is_none());
        }
        assert_eq!(app.name_draft, "TesX");
        assert_eq!(app.presets[0].as_ref().unwrap().name, "Test");
        app
    }

    #[test]
    fn outside_click_discards_name_draft_without_activating_any_target() {
        for target in [
            Some(Target::Tab(Tab::Main)),
            Some(Target::Control(Focus::PresetName(1))),
            Some(Target::PresetAction(0, KeyCode::Char('d'))),
            None, // Blank space must cancel too.
        ] {
            let mut app = editing_preset();
            let hits = render(&app, 120, 40);
            let kind = MouseEventKind::Down(MouseButton::Left);
            let event = match target {
                Some(target) => event_at(&hits, target, kind),
                None => MouseEvent {
                    kind,
                    column: 0,
                    row: 0,
                    modifiers: KeyModifiers::NONE,
                },
            };
            let key = handle_mouse(&mut app, event, &hits).unwrap();
            assert_eq!(key, KeyCode::Esc);
            assert!(crate::handle_key(&mut app, key, KeyModifiers::NONE).is_none());
            assert!(!app.editing_preset_name);
            assert!(app.name_draft.is_empty());
            assert_eq!(app.presets[0].as_ref().unwrap().name, "Test");
            assert_eq!(app.presets[1].as_ref().unwrap().name, "Other");
            assert_eq!(app.active_tab, Tab::Presets);
            assert_eq!(app.focus, Focus::PresetName(0));
            // A subsequent click can navigate normally.
            click(&mut app, &hits, Target::Tab(Tab::Main));
            assert_eq!(app.active_tab, Tab::Main);
        }
    }

    #[test]
    fn inside_click_and_non_click_events_keep_name_draft_active() {
        let mut app = editing_preset();
        let hits = render(&app, 120, 40);
        assert_label_target(&app, "TesX_", Target::Control(Focus::PresetName(0)), false);
        assert!(click(&mut app, &hits, Target::Control(Focus::PresetName(0))).is_none());
        for kind in [
            MouseEventKind::Moved,
            MouseEventKind::ScrollUp,
            MouseEventKind::Up(MouseButton::Left),
            MouseEventKind::Down(MouseButton::Right),
            MouseEventKind::Drag(MouseButton::Left),
        ] {
            assert!(dispatch(&mut app, &hits, Target::Tab(Tab::Main), kind).is_none());
        }
        assert!(app.editing_preset_name);
        assert_eq!(app.name_draft, "TesX");
        assert_eq!(app.presets[0].as_ref().unwrap().name, "Test");
    }

    #[test]
    fn device_name_row_is_clickable_and_click_outside_cancels_edit() {
        let mut app = App {
            device_model: DeviceModel::Mvx2uGen2,
            active_tab: Tab::Info,
            focus: Focus::DeviceName,
            ..App::default()
        };
        assert_label_target(
            &app,
            "Device Name",
            Target::Control(Focus::DeviceName),
            false,
        );
        app.editing_device_name = true;
        app.name_draft = String::from("New");
        let hits = render(&app, 120, 40);
        assert!(click(&mut app, &hits, Target::Control(Focus::DeviceName)).is_none());
        assert!(app.editing_device_name, "a click inside keeps editing");
        assert!(click(&mut app, &hits, Target::Tab(Tab::Main)).is_none());
        assert!(!app.editing_device_name);
        assert_eq!(app.device_state.device_name, "Unknown");
    }

    #[test]
    fn help_blocks_clicks_and_any_click_cancels_reset_confirmation() {
        let mut app = App {
            device_model: DeviceModel::Mv7Plus,
            active_tab: Tab::Info,
            ..App::default()
        };
        let hits = render(&app, 120, 50);
        app.help_visible = true;
        click(&mut app, &hits, Target::Control(Focus::FactoryReset));
        assert!(!app.confirming_factory_reset);
        app.help_visible = false;
        assert!(click(&mut app, &hits, Target::Control(Focus::FactoryReset)).is_none());
        assert_eq!(app.focus, Focus::FactoryReset);
        assert!(!app.confirming_factory_reset);
        let arm = |app: &mut App| {
            assert!(click(app, &hits, Target::Control(Focus::FactoryReset)).is_none());
            assert!(app.confirming_factory_reset);
        };

        // A double-click on the button cancels rather than confirms.
        arm(&mut app);
        assert!(click(&mut app, &hits, Target::Control(Focus::FactoryReset)).is_none());
        assert!(!app.confirming_factory_reset);

        // Clicking elsewhere cancels and consumes the click, like any other key.
        arm(&mut app);
        assert!(click(&mut app, &hits, Target::Tab(Tab::Main)).is_none());
        assert!(!app.confirming_factory_reset);
        assert_eq!(app.active_tab, Tab::Info);

        // Non-click events leave it pending; only Enter confirms.
        arm(&mut app);
        let scroll = event_at(
            &hits,
            Target::Control(Focus::FactoryReset),
            MouseEventKind::ScrollUp,
        );
        assert!(handle_mouse(&mut app, scroll, &hits).is_none());
        assert!(app.confirming_factory_reset);
        assert!(matches!(
            crate::handle_key(&mut app, KeyCode::Enter, KeyModifiers::NONE),
            Some(DeviceAction::FactoryReset)
        ));
    }

    #[test]
    fn preset_buttons_fire_only_on_a_second_click_on_the_same_button() {
        let mut app = App {
            active_tab: Tab::Presets,
            focus: Focus::PresetActions(0),
            ..App::default()
        };
        app.presets[0] = Some(PresetSlot::from_device_state(
            "Test",
            &app.device_state,
            app.device_model,
        ));
        let hits = render(&app, 120, 40);
        let delete = Target::PresetAction(0, KeyCode::Char('d'));
        let save = Target::PresetAction(0, KeyCode::Char('s'));
        let load = Target::PresetAction(0, KeyCode::Enter);

        // Keyboard focus selects the row, not a button.
        assert!(click(&mut app, &hits, delete).is_none());
        // A click on a neighbouring button re-arms instead of firing.
        assert!(click(&mut app, &hits, load).is_none());
        assert!(click(&mut app, &hits, save).is_none());
        assert!(click(&mut app, &hits, delete).is_none());
        assert_eq!(app.focus, Focus::PresetActions(0));

        // A click on blank space disarms.
        let blank = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        };
        assert_eq!(hits.target_at(blank.column, blank.row), None);
        assert!(handle_mouse(&mut app, blank, &hits).is_none());
        assert!(click(&mut app, &hits, delete).is_none());

        assert!(matches!(
            click(&mut app, &hits, delete),
            Some(DeviceAction::DeletePreset(0))
        ));
        // Firing disarms, so a triple-click doesn't repeat the action.
        assert!(click(&mut app, &hits, delete).is_none());
    }

    #[test]
    fn custom_led_colors_have_targets_only_when_rendered() {
        let mut app = App {
            device_model: DeviceModel::Mv7Plus,
            active_tab: Tab::Led,
            ..App::default()
        };
        app.device_state.led_solid_theme = LedSolidTheme::Custom;
        app.device_state.led_pulsing_theme = LedPulsingTheme::Custom;
        app.device_state.led_live_theme = LedLiveTheme::Custom;
        for (behavior, focus) in [
            (LedBehavior::Solid, Focus::LedSolidR),
            (LedBehavior::Pulsing, Focus::LedPulsingB),
            (LedBehavior::Live, Focus::LedLiveInteriorG),
        ] {
            app.device_state.led_behavior = behavior;
            let hits = render(&app, 120, 40);
            assert!(
                dispatch(
                    &mut app,
                    &hits,
                    Target::Control(focus),
                    MouseEventKind::ScrollUp
                )
                .is_some()
            );
        }
    }

    #[test]
    fn resize_rebuilds_regions_and_ignores_non_action_events() {
        let mut app = App::default();
        for (width, height) in [(160, 50), (80, 24), (20, 10), (1, 1)] {
            for tab in Tab::ALL {
                app.active_tab = tab;
                let hits = render(&app, width, height);
                for (area, _) in &hits.regions {
                    assert!(area.right() <= width && area.bottom() <= height);
                }
                assert_eq!(hits.target_at(width, height), None);
            }
        }
        app.active_tab = Tab::Main;
        let hits = render(&app, 120, 40);
        for kind in [
            MouseEventKind::Moved,
            MouseEventKind::Drag(MouseButton::Left),
            MouseEventKind::Up(MouseButton::Left),
            MouseEventKind::Down(MouseButton::Right),
        ] {
            assert!(dispatch(&mut app, &hits, Target::Control(Focus::Mute), kind).is_none());
        }
        assert!(!app.device_state.muted);
    }
}
