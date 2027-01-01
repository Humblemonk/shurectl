//! TUI rendering using ratatui.

use crossterm::event::KeyCode;
use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Direction, Layout, Margin, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Gauge, Padding, Paragraph, Tabs, Wrap},
};

use crate::app::{App, Focus, Tab};
use crate::firmware::FirmwareStatus;
use crate::gain_check::GainCheck;
use crate::meter::MeterInput;
use crate::mouse::{HitMap, Target};
use crate::picker::{Picker, PickerRow};
use crate::presets::{PresetProblem, PresetSlot};
use crate::protocol::{
    AutoGain, AutoTone, CompressorPreset, DeviceModel, DeviceState, EQ_BAND_FREQS, EqPreset,
    HpfFrequency, InputMode, LedBehavior, LedLiveTheme, LedPulsingTheme, LedSolidTheme,
    MicPosition, MicPreset, ReverbType, format_gain,
};

/// Keep hit regions beside the layout that draws them, not in a second layout.
struct UiFrame<'a, 'b> {
    frame: &'a mut Frame<'b>,
    hits: HitMap,
}

impl UiFrame<'_, '_> {
    fn control(&mut self, area: Rect, focus: Focus) {
        self.hits
            .control(area.intersection(self.frame.area()), focus);
    }

    fn pill(&mut self, area: Rect, focus: Focus, presses: usize) {
        self.hits.add(
            area.intersection(self.frame.area()),
            Target::Pill(focus, presses),
        );
    }

    fn render_widget(&mut self, widget: impl ratatui::widgets::Widget, area: Rect) {
        self.frame.render_widget(widget, area);
    }
}

// ── Palette ───────────────────────────────────────────────────────────────────
// Shure's "Prism" web palette and MOTIV Mix: lime on near-black.
const C_ACCENT: Color = Color::Rgb(178, 255, 51); // prismgreen
const C_BG: Color = Color::Rgb(22, 22, 22); // prismgray-s70
const C_SURFACE: Color = Color::Rgb(34, 34, 34); // prismgray-s60
const C_BORDER: Color = Color::Rgb(64, 64, 65); // prismgray-s40
const C_TEXT: Color = Color::White;
const C_DIM: Color = Color::Rgb(140, 140, 142); // prismgray-s20
// MOTIV Mix's meter green; bluer than C_ACCENT so an ON value never reads as focus.
const C_SUCCESS: Color = Color::Rgb(0, 200, 83);
const C_ERROR: Color = Color::Rgb(255, 101, 103);
const C_WARN: Color = Color::Rgb(255, 170, 0);
const C_FOCUS: Color = C_ACCENT;
// prismgray-s30: 3:1 on C_BG, below the 4.5:1 text minimum, so only for inactive things.
const C_DISABLED: Color = Color::Rgb(98, 98, 100);
// Darker than prismblue (C_PLAYBACK_LEVEL), so the two monitor gauges stay distinct.
const C_BLUE: Color = Color::Rgb(50, 150, 220);

/// A text row clipped to its widget's inner area, including tiny terminals.
fn text_row(inner: Rect, offset: u16) -> Rect {
    Rect::new(inner.x, inner.y.saturating_add(offset), inner.width, 1).intersection(inner)
}

fn focused_style(focused: bool) -> Style {
    if focused {
        Style::default().fg(C_FOCUS).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(C_TEXT)
    }
}

/// A rounded block whose border turns thick and lights up when its control has
/// focus, so focus doesn't rely on lime alone (ON is green). Gauges that show
/// their value in the title add their own.
fn focus_border(focused: bool) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(if focused {
            BorderType::Thick
        } else {
            BorderType::Rounded
        })
        .border_style(Style::default().fg(if focused { C_FOCUS } else { C_BORDER }))
}

/// A rounded block whose title and border light up when one of its controls has focus.
fn focus_block(title: &str, focused: bool) -> Block<'static> {
    alert_block(title, focused, None)
}

/// `focus_block()` whose title and border take the `alert` color (red while muted,
/// amber while locked) when it isn't focused.
fn alert_block(title: &str, focused: bool, alert: Option<Color>) -> Block<'static> {
    let alert = alert.filter(|_| !focused);
    let title_style = match alert {
        Some(color) => Style::default().fg(color).add_modifier(Modifier::BOLD),
        None => focused_style(focused),
    };
    let block = focus_border(focused).title(Span::styled(format!("  {title}  "), title_style));
    match alert {
        Some(color) => block.border_style(Style::default().fg(color)),
        None => block,
    }
}

/// Append `span` to `spans` only when it fits within `width` cells.
fn push_if_fits<'a>(spans: &mut Vec<Span<'a>>, span: Span<'a>, width: u16) {
    let used: usize = spans.iter().map(Span::width).sum();
    if used + span.width() <= usize::from(width) {
        spans.push(span);
    }
}

/// `spans`, then the focused control's key `hint` while `focused`, as long as
/// the line still fits `width`. A hint that doesn't fit is left out rather than
/// cut mid-word; the status bar and help list the same keys.
fn with_hint<'a>(spans: Vec<Span<'a>>, focused: bool, hint: &'a str, width: u16) -> Line<'a> {
    with_colored_hint(spans, focused, hint, C_DIM, width)
}

fn with_colored_hint<'a>(
    mut spans: Vec<Span<'a>>,
    show: bool,
    hint: &'a str,
    color: Color,
    width: u16,
) -> Line<'a> {
    if show {
        push_if_fits(
            &mut spans,
            Span::styled(hint, Style::default().fg(color)),
            width,
        );
    }
    Line::from(spans)
}

/// `spans`, then the name-editing hint while `editing` or `[Enter] rename`
/// while `can_rename`, left out whole when the line wouldn't fit `width`.
fn with_name_hint<'a>(
    spans: Vec<Span<'a>>,
    editing: bool,
    can_rename: bool,
    width: u16,
) -> Line<'a> {
    let (hint, color) = if editing {
        ("  [Enter] save  [Esc/click outside] cancel", C_ACCENT)
    } else {
        ("  [Enter] rename", C_DIM)
    };
    with_colored_hint(spans, editing || can_rename, hint, color, width)
}

/// A slider: its label, the value in bold accent and the adjust hint (while
/// focused) in the title, and a `color` bar that turns bold on focus, for a
/// gauge `width` cells wide. Callers add the ratio and label.
fn slider_gauge(
    label: &str,
    value: &str,
    focused: bool,
    color: Color,
    width: u16,
) -> Gauge<'static> {
    let title = with_hint(
        vec![
            Span::styled(format!("  {label}  "), focused_style(focused)),
            Span::styled(
                format!(" {value} "),
                Style::default().fg(C_TEXT).add_modifier(Modifier::BOLD),
            ),
        ],
        focused,
        "  ◄ ► to adjust",
        width.saturating_sub(2),
    );
    let block = focus_border(focused).title(title);
    let bar_style = Style::default().fg(color).bg(C_SURFACE);
    Gauge::default().block(block).gauge_style(if focused {
        bar_style.add_modifier(Modifier::BOLD)
    } else {
        bar_style
    })
}

/// Make a whole multi-row block clickable: each row's control owns the block
/// from its row down (the first also takes the title), and later regions win.
/// Rows squeezed out of a short terminal take nothing.
fn control_rows(
    f: &mut UiFrame,
    block_area: Rect,
    rows: &[Rect],
    focuses: impl Iterator<Item = Focus>,
) {
    for (i, (row, focus)) in rows.iter().zip(focuses).enumerate() {
        if row.height == 0 {
            continue;
        }
        let top = if i == 0 { block_area.y } else { row.y };
        let height = block_area.bottom().saturating_sub(top);
        f.control(
            Rect::new(block_area.x, top, block_area.width, height),
            focus,
        );
    }
}

fn bool_span(val: bool) -> Span<'static> {
    if val {
        Span::styled(
            "● ON ",
            Style::default().fg(C_SUCCESS).add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled("○ OFF", Style::default().fg(C_DIM))
    }
}

/// The smallest terminal, as (width, height), that shows every control, value,
/// warning and click target of every model on every tab and focus: the VT100's
/// 80x24, still the default terminal window and btop's minimum.
/// `every_screen_fits_the_min_size` checks it.
pub const MIN_SIZE: (u16, u16) = (80, 24);

/// Whether `area` is at least `MIN_SIZE`. Smaller, `draw()` shows only a notice.
pub fn fits(area: Rect) -> bool {
    area.width >= MIN_SIZE.0 && area.height >= MIN_SIZE.1
}

/// The version on the Info tab. Tests pin it, so a release bump doesn't change
/// the golden renders.
#[cfg(not(test))]
const VERSION: &str = env!("CARGO_PKG_VERSION");
#[cfg(test)]
const VERSION: &str = "0.0.0";

/// Entry point called once per frame from main.
pub fn draw(frame: &mut Frame, app: &App) -> HitMap {
    if fits(frame.area()) {
        draw_ui(frame, app)
    } else {
        draw_too_small(frame);
        HitMap::default()
    }
}

/// The whole UI, whatever the terminal's size.
fn draw_ui(frame: &mut Frame, app: &App) -> HitMap {
    let size = frame.area();
    let mut context = UiFrame {
        frame,
        hits: HitMap::default(),
    };
    let f = &mut context;

    // Background
    f.render_widget(Block::default().style(Style::default().bg(C_BG)), size);

    // Outer layout: header / tabs / content / status bar
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // header
            Constraint::Length(1), // tabs
            Constraint::Min(0),    // content
            Constraint::Length(1), // status
        ])
        .split(size);

    draw_header(f, app, chunks[0]);
    draw_tabs(f, app, chunks[1]);

    match app.active_tab {
        _ if app.settings_never_read => draw_never_read(f, app, chunks[2]),
        Tab::Main => draw_main_tab(f, app, chunks[2]),
        Tab::Eq => draw_eq_tab(f, app, chunks[2]),
        Tab::Dynamics => draw_dynamics_tab(f, app, chunks[2]),
        Tab::Reverb => draw_reverb_tab(f, app, chunks[2]),
        Tab::Led => draw_led_tab(f, app, chunks[2]),
        Tab::Presets => draw_presets_tab(f, app, chunks[2]),
        Tab::Info => draw_info_tab(f, app, chunks[2]),
    }

    draw_status(f, app, chunks[3]);
    // Over the tab's content only: the tabs and status bar stay in view.
    draw_preset_load_box(f, app, chunks[2]);

    if app.help_visible {
        // Demo mode has no firmware version, so `u` never opens anything there.
        let firmware_key = crate::firmware::is_compared(app.device_model) && !app.demo_mode;
        draw_help_overlay(f, app.device_model, firmware_key, size);
    }
    if let Some(newest) = app.firmware_update().filter(|_| app.firmware_notice_open()) {
        draw_firmware_notice(f, &app.device_state.firmware_version, newest, size);
    }
    context.hits
}

/// btop's notice: the terminal's size, each side red while it is too small,
/// and the size shurectl needs.
fn draw_too_small(f: &mut Frame) {
    let area = f.area();
    f.render_widget(Block::default().style(Style::default().bg(C_BG)), area);
    let (min_width, min_height) = MIN_SIZE;
    let heading = Style::default().fg(C_TEXT).add_modifier(Modifier::BOLD);
    let text = Style::default().fg(C_TEXT);
    let side = |have: u16, need: u16| {
        Span::styled(
            have.to_string(),
            Style::default()
                .fg(if have < need { C_ERROR } else { C_SUCCESS })
                .add_modifier(Modifier::BOLD),
        )
    };
    let lines = vec![
        Line::from(Span::styled("Terminal size too small:", heading)),
        Line::from(vec![
            Span::styled("Width = ", text),
            side(area.width, min_width),
            Span::styled(" Height = ", text),
            side(area.height, min_height),
        ]),
        Line::from(""),
        Line::from(Span::styled("Needed for shurectl:", heading)),
        Line::from(Span::styled(
            format!("Width = {min_width} Height = {min_height}"),
            text,
        )),
    ];
    let top = area.height.saturating_sub(lines.len() as u16) / 2;
    f.render_widget(
        Paragraph::new(lines).alignment(Alignment::Center),
        Rect::new(area.x, area.y + top, area.width, area.height - top),
    );
}

fn draw_header(f: &mut UiFrame, app: &App, area: Rect) {
    let (connection_label, connection_color) = if app.demo_mode {
        (" [DEMO — no device] ", C_WARN)
    } else if app.device_connected {
        (" [CONNECTED] ", C_SUCCESS)
    } else {
        (" [DISCONNECTED] ", C_ERROR)
    };
    let demo_tag = Span::styled(
        connection_label,
        Style::default()
            .fg(connection_color)
            .add_modifier(Modifier::BOLD),
    );

    // Identity label: the user-set device name when present, otherwise the model.
    let device_label: &str = if app.device_state.device_name != "Unknown" {
        &app.device_state.device_name
    } else {
        app.device_model.display_name()
    };

    let mut title = vec![
        Span::styled(
            "shurectl",
            Style::default().fg(C_ACCENT).add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        demo_tag,
        Span::styled(format!("  {device_label}"), Style::default().fg(C_TEXT)),
    ];
    let serial = Span::styled(
        format!("  S/N: {}", app.device_state.display_serial()),
        Style::default().fg(C_DIM),
    );

    // The firmware update badge, right-aligned with a space either side. The
    // S/N gives way to it whole (the Info tab shows it too), then the name is
    // cut, so the badge always shows.
    let badge = app
        .firmware_update()
        .map(|newest| Span::styled(format!(" [↑ UPDATE {newest}] "), header_badge_style()));
    let badge_width = badge.as_ref().map_or(0, Span::width);
    let used: usize = title.iter().map(Span::width).sum();
    if badge.is_none() || used + serial.width() + badge_width <= usize::from(area.width) {
        title.push(serial);
    }

    // One row, like the status bar, so the tabs get the height an 80x24 terminal has.
    let p = Paragraph::new(Line::from(title)).style(Style::default().bg(C_SURFACE));
    f.render_widget(p, area);
    if let Some(badge) = badge {
        let width = badge_width as u16;
        let badge_area =
            Rect::new(area.right().saturating_sub(width), area.y, width, 1).intersection(area);
        f.render_widget(
            Paragraph::new(badge).style(Style::default().bg(C_SURFACE)),
            badge_area,
        );
        // The brackets and what's between them, not the spaces either side.
        f.hits.add(
            Rect::new(
                badge_area.x + 1,
                badge_area.y,
                badge_area.width.saturating_sub(2),
                1,
            ),
            Target::FirmwareBadge,
        );
    }
}

/// Amber, as the Info tab's "Update … available": a caution, not an error.
fn header_badge_style() -> Style {
    Style::default().fg(C_WARN).add_modifier(Modifier::BOLD)
}

fn draw_tabs(f: &mut UiFrame, app: &App, area: Rect) {
    // Tabs the model has no settings for (Reverb and LED on most devices) are
    // hidden entirely. Temporarily locked tabs (EQ, Dynamics on MVX2U Gen 1 and
    // MV7 in Auto mode) remain visible with a lock icon since they're meaningful
    // but currently inaccessible.
    let visible: Vec<Tab> = Tab::ALL
        .iter()
        .copied()
        .filter(|t| !app.is_tab_hidden(*t))
        .collect();

    let titles: Vec<Line> = visible
        .iter()
        .map(|t| {
            if app.is_tab_locked(*t) {
                Line::from(Span::styled(
                    format!("{}🔒", t.title()),
                    Style::default().fg(C_DISABLED),
                ))
            } else {
                Line::from(t.title())
            }
        })
        .collect();

    // Tabs adds one space on either side and a one-cell divider. Use Line's
    // display width so the lock icon doesn't shift subsequent click targets.
    let mut x = area.x;
    for (tab, title) in visible.iter().zip(&titles) {
        let width = title.width() as u16 + 2;
        f.hits.add(
            Rect::new(x, area.y, width, 1).intersection(area),
            Target::Tab(*tab),
        );
        x = x.saturating_add(width + 1);
    }

    let selected = visible
        .iter()
        .position(|t| *t == app.active_tab)
        .unwrap_or(0);

    let tabs = Tabs::new(titles)
        .select(selected)
        .style(Style::default().fg(C_DIM).bg(C_BG))
        // MOTIV Mix's Mixer / Library tabs: bold white over a lime underline.
        .highlight_style(
            Style::default()
                .fg(C_TEXT)
                .underline_color(C_ACCENT)
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        )
        .divider(Span::styled("│", Style::default().fg(C_BORDER)));

    f.render_widget(tabs, area);
}

fn draw_status(f: &mut UiFrame, app: &App, area: Rect) {
    let (msg, color) = status_message(&app.status_message, app.status_is_error);

    // The message comes first so errors are never cut; when the full hint no
    // longer fits after it, the short one keeps the way to help and out.
    let (hint, short_hint, hint_color) = if app.editing_name() {
        (
            " Editing name — [Enter] save  [Esc/click outside] cancel  [Backspace] delete",
            " [Enter] save  [Esc] cancel",
            C_ACCENT,
        )
    } else if app.input_cut_short {
        // Keys meant for what losing the device closed are held until Esc
        // (`App::input_cut_short`), so offer nothing else.
        (" [Esc] Continue", " [Esc] Continue", C_ACCENT)
    } else if app.firmware_notice_open() {
        // The notice takes every key but these.
        (" [u/Esc] Close  [q] Quit", " [u/Esc] Close", C_DIM)
    } else if app.shows_no_controls() {
        // No control to adjust; `r` tries for the device again.
        (
            " [r] Retry  [?] Help  [q] Quit",
            " [?] Help  [q] Quit",
            C_DIM,
        )
    } else if app.settings_never_read {
        (
            " [Enter] Mute  [r] Refresh  [?] Help  [q] Quit",
            " [?] Help  [q] Quit",
            C_DIM,
        )
    } else if app.can_flatten_eq() {
        (
            " [Tab] Next section  [↑↓] Focus  [←→/Enter] Adjust  [f] Flat  [r] Refresh  [?] Help  [q] Quit",
            " [?] Help  [q] Quit",
            C_DIM,
        )
    } else {
        (
            " [Tab] Next section  [↑↓] Focus  [←→/Enter] Adjust  [r] Refresh  [?] Help  [q] Quit",
            " [?] Help  [q] Quit",
            C_DIM,
        )
    };
    f.render_widget(
        status_bar(msg, color, (hint, short_hint, hint_color), area.width),
        area,
    );
}

/// A status bar `width` wide: `msg` first so errors are never cut, then the
/// full key hint, or the short one when the full one no longer fits after it,
/// or none when neither does, so no key is cut mid-word.
fn status_bar(
    msg: String,
    color: Color,
    (hint, short_hint, hint_color): (&'static str, &'static str, Color),
    width: u16,
) -> Paragraph<'static> {
    let msg = Span::styled(msg, Style::default().fg(color));
    let gap = Span::raw("   ");
    let fits =
        |hint: &str| msg.width() + gap.width() + Span::raw(hint).width() <= usize::from(width);
    let hint = if fits(hint) {
        hint
    } else if fits(short_hint) {
        short_hint
    } else {
        ""
    };
    Paragraph::new(Line::from(vec![
        msg,
        gap,
        Span::styled(hint, Style::default().fg(hint_color)),
    ]))
    .style(Style::default().bg(C_SURFACE))
}

/// A status message as the status bar shows it: errors red behind a cross.
fn status_message(message: &str, is_error: bool) -> (String, Color) {
    if is_error {
        (format!("✗ {message}"), C_ERROR)
    } else {
        (format!("  {message}"), C_DIM)
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Main Tab
// ─────────────────────────────────────────────────────────────────────────────
fn draw_main_tab(f: &mut UiFrame, app: &App, area: Rect) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(60), Constraint::Percentage(40)])
        .split(area);

    draw_main_left(f, app, cols[0]);
    draw_main_right(f, app, cols[1]);
}

fn draw_main_left(f: &mut UiFrame, app: &App, area: Rect) {
    match (app.device_model, app.device_state.mode) {
        (DeviceModel::Mv7Plus, InputMode::Manual) => draw_main_left_mv7plus(f, app, area),
        (DeviceModel::Mv7Plus, InputMode::Auto) => draw_main_left_mv7plus_auto(f, app, area),
        (DeviceModel::Mv6, InputMode::Manual) => draw_main_left_mv6_manual(f, app, area),
        (DeviceModel::Mv6, InputMode::Auto) => draw_main_left_mv6_auto(f, app, area),
        (DeviceModel::Mv6Gen2, InputMode::Manual) => draw_main_left_mv6_manual(f, app, area),
        (DeviceModel::Mv6Gen2, InputMode::Auto) => draw_main_left_mv6_gen2_auto(f, app, area),
        (DeviceModel::Mv7, InputMode::Manual) => draw_main_left_mv7_manual(f, app, area),
        (DeviceModel::Mv7, InputMode::Auto) => draw_main_left_mv7_auto(f, app, area),
        (DeviceModel::Mvx2uGen2, InputMode::Manual) => draw_main_left_gen2_manual(f, app, area),
        (DeviceModel::Mvx2uGen2, InputMode::Auto) => draw_main_left_gen2_auto(f, app, area),
        (DeviceModel::Mvx2u, InputMode::Auto) => draw_main_left_auto(f, app, area),
        (DeviceModel::Mvx2u, InputMode::Manual) => draw_main_left_manual(f, app, area),
    }
}

fn draw_main_left_mv7plus(f: &mut UiFrame, app: &App, area: Rect) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // mode | mute
            Constraint::Length(3), // gain
            Constraint::Length(4), // level meter
            Constraint::Length(4), // monitor mix (mic + playback level)
            Constraint::Min(0),    // spacer
        ])
        .horizontal_margin(1)
        .split(area);

    draw_mode_mute_row(f, app, rows[0]);

    draw_gain_gauge(f, app, rows[1]);

    draw_meter(f, app, rows[2]);
    draw_monitor_mix_gauge(f, app, rows[3]);
}

fn draw_main_left_mv7plus_auto(f: &mut UiFrame, app: &App, area: Rect) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // mode | mute
            Constraint::Length(4), // level meter
            Constraint::Length(4), // monitor mix (mic + playback level)
            Constraint::Min(0),    // spacer
        ])
        .horizontal_margin(1)
        .split(area);

    draw_mode_mute_row(f, app, rows[0]);
    draw_meter(f, app, rows[1]);
    draw_monitor_mix_gauge(f, app, rows[2]);
}

// MV7 Manual: Mode → Mute → Gain → Meter → MonitorMix → Lock
fn draw_main_left_mv7_manual(f: &mut UiFrame, app: &App, area: Rect) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // mode | mute
            Constraint::Length(3), // gain gauge
            Constraint::Length(4), // level meter
            Constraint::Length(3), // monitor mix
            Constraint::Length(3), // lock
            Constraint::Min(0),    // spacer
        ])
        .horizontal_margin(1)
        .split(area);

    draw_mode_mute_row(f, app, rows[0]);
    draw_gain_gauge(f, app, rows[1]);
    draw_meter(f, app, rows[2]);
    draw_monitor_mix_gauge(f, app, rows[3]);
    draw_config_lock_block(f, app, rows[4]);
}

// MV7 Auto: Mode → Mute → Auto Level (Position, Tone) → Meter → MonitorMix → Lock
fn draw_main_left_mv7_auto(f: &mut UiFrame, app: &App, area: Rect) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // mode | mute
            Constraint::Length(4), // auto controls (2 rows + 2 borders)
            Constraint::Length(4), // level meter
            Constraint::Length(3), // monitor mix
            Constraint::Length(3), // lock
            Constraint::Min(0),    // spacer
        ])
        .horizontal_margin(1)
        .split(area);

    draw_mode_mute_row(f, app, rows[0]);
    draw_auto_controls(f, app, rows[1], &[AutoRow::Position, AutoRow::Tone]);
    draw_meter(f, app, rows[2]);
    draw_monitor_mix_gauge(f, app, rows[3]);
    draw_config_lock_block(f, app, rows[4]);
}

fn draw_main_left_mv6_manual(f: &mut UiFrame, app: &App, area: Rect) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // mode | mute
            Constraint::Length(3), // gain gauge
            Constraint::Length(3), // gain lock
            Constraint::Length(4), // level meter
            Constraint::Length(4), // monitor mix (mic + playback level)
            Constraint::Length(3), // mic preset (MV6 Gen 2)
            Constraint::Min(0),    // spacer
        ])
        .horizontal_margin(1)
        .split(area);

    draw_mode_mute_row(f, app, rows[0]);

    draw_gain_gauge(f, app, rows[1]);

    draw_gain_lock_block(f, app, rows[2]);

    draw_meter(f, app, rows[3]);
    draw_monitor_mix_gauge(f, app, rows[4]);
    if app.device_model.has_mic_presets() {
        draw_mic_preset_block(f, app, rows[5]);
    }
}

/// MV6 Gen 2 built-in presets. None is highlighted when the mode, Denoiser and
/// Popper Stopper match none of them, as the mic itself reports.
fn draw_mic_preset_block(f: &mut UiFrame, app: &App, area: Rect) {
    f.control(area, Focus::MicPreset);
    let focused = app.focus == Focus::MicPreset;
    let current = MicPreset::matching(&app.device_state);
    // In the title, so the row still fits an 80-column terminal.
    let title = if current.is_some() {
        "Mic Preset"
    } else {
        "Mic Preset (custom)"
    };
    let block = focus_block(title, focused);
    let options = MicPreset::ALL.map(|preset| (preset.label(), current == Some(preset)));
    let spans = option_strip(
        f,
        Focus::MicPreset,
        block.inner(area),
        Span::styled("Preset:  ", Style::default().fg(C_DIM)),
        &options,
    );
    let line = with_hint(spans, focused, "  [Enter] cycle", block.inner(area).width);
    f.render_widget(Paragraph::new(line).block(block), area);
}

fn draw_main_left_mv6_auto(f: &mut UiFrame, app: &App, area: Rect) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // mode | mute
            Constraint::Length(4), // level meter
            Constraint::Length(4), // monitor mix (mic + playback level)
            Constraint::Min(0),    // spacer
        ])
        .horizontal_margin(1)
        .split(area);

    draw_mode_mute_row(f, app, rows[0]);
    draw_meter(f, app, rows[1]);
    draw_monitor_mix_gauge(f, app, rows[2]);
}

// MV6 Gen 2 Auto: the MV6 Auto layout plus its Auto Level controls, placed where
// the MVX2U Gen 1 has them (between Mute and the meter), the MV7+ Mic Level and
// Playback Level, and the Mic Preset last.
fn draw_main_left_mv6_gen2_auto(f: &mut UiFrame, app: &App, area: Rect) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // mode | mute
            Constraint::Length(4), // auto controls (2 rows + 2 borders)
            Constraint::Length(4), // level meter
            Constraint::Length(4), // monitor mix (mic + playback level)
            Constraint::Length(3), // mic preset
            Constraint::Min(0),    // spacer
        ])
        .horizontal_margin(1)
        .split(area);

    draw_mode_mute_row(f, app, rows[0]);
    draw_auto_controls(
        f,
        app,
        rows[1],
        &[AutoRow::TargetLevel, AutoRow::AdaptationRate],
    );
    draw_meter(f, app, rows[2]);
    draw_monitor_mix_gauge(f, app, rows[3]);
    draw_mic_preset_block(f, app, rows[4]);
}

// Gen 2 Manual: Mode → Mute → Gain → GainLock → Meter → MonitorMix → Phantom
fn draw_main_left_gen2_manual(f: &mut UiFrame, app: &App, area: Rect) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // mode | mute
            Constraint::Length(3), // gain gauge
            Constraint::Length(3), // gain lock
            Constraint::Length(4), // level meter
            Constraint::Length(4), // monitor mix (mic + playback level)
            Constraint::Length(3), // phantom
            Constraint::Min(0),    // spacer
        ])
        .horizontal_margin(1)
        .split(area);

    draw_mode_mute_row(f, app, rows[0]);

    draw_gain_gauge(f, app, rows[1]);

    draw_gain_lock_block(f, app, rows[2]);
    draw_meter(f, app, rows[3]);
    draw_monitor_mix_gauge(f, app, rows[4]);
    draw_phantom_block(f, app, rows[5]);
}

// Gen 2 Auto: Mode → Mute → Meter → MonitorMix → Phantom
fn draw_main_left_gen2_auto(f: &mut UiFrame, app: &App, area: Rect) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // mode | mute
            Constraint::Length(4), // level meter
            Constraint::Length(4), // monitor mix (mic + playback level)
            Constraint::Length(3), // phantom
            Constraint::Min(0),    // spacer
        ])
        .horizontal_margin(1)
        .split(area);

    draw_mode_mute_row(f, app, rows[0]);
    draw_meter(f, app, rows[1]);
    draw_monitor_mix_gauge(f, app, rows[2]);
    draw_phantom_block(f, app, rows[3]);
}

fn draw_main_left_manual(f: &mut UiFrame, app: &App, area: Rect) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // mode | mute
            Constraint::Length(3), // gain gauge (1 bar + 2 borders)
            Constraint::Length(4), // level meter (bar + ruler + 2 borders)
            Constraint::Length(3), // monitor mix (1 bar + 2 borders)
            Constraint::Length(3), // phantom     (1 line + 2 borders)
            Constraint::Length(3), // lock        (1 line + 2 borders)
            Constraint::Min(0),    // spacer
        ])
        .horizontal_margin(1)
        .split(area);

    draw_mode_mute_row(f, app, rows[0]);

    draw_gain_gauge(f, app, rows[1]);

    draw_main_shared(f, app, &rows[2..]);
}

fn draw_main_left_auto(f: &mut UiFrame, app: &App, area: Rect) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // mode | mute
            Constraint::Length(5), // auto controls (3 rows + 2 borders)
            Constraint::Length(4), // level meter   (bar + ruler + 2 borders)
            Constraint::Length(3), // monitor mix   (1 bar + 2 borders)
            Constraint::Length(3), // phantom       (1 line + 2 borders)
            Constraint::Length(3), // lock          (1 line + 2 borders)
            Constraint::Min(0),    // spacer
        ])
        .horizontal_margin(1)
        .split(area);

    draw_mode_mute_row(f, app, rows[0]);
    draw_auto_controls(
        f,
        app,
        rows[1],
        &[AutoRow::Position, AutoRow::Tone, AutoRow::Gain],
    );
    draw_main_shared(f, app, &rows[2..]);
}

/// One row of the Auto Level controls block. Each model passes the rows it has.
#[derive(Clone, Copy)]
enum AutoRow {
    Position,
    Tone,
    /// MVX2U Gen 1 Auto Gain.
    Gain,
    /// MV6 Gen 2 Target Level: the same setting as `Gain`, under its own name.
    TargetLevel,
    AdaptationRate,
}

impl AutoRow {
    fn focus(self) -> Focus {
        match self {
            AutoRow::Position => Focus::AutoPosition,
            AutoRow::Tone => Focus::AutoTone,
            AutoRow::Gain | AutoRow::TargetLevel => Focus::AutoGain,
            AutoRow::AdaptationRate => Focus::AdaptationRate,
        }
    }

    fn label(self) -> &'static str {
        match self {
            AutoRow::Position => "Mic Position:",
            AutoRow::Tone => "Tone:",
            AutoRow::Gain => "Gain:",
            AutoRow::TargetLevel => "Target Level:",
            AutoRow::AdaptationRate => "Adaptation Rate:",
        }
    }

    /// Each option's label and whether it is the current value.
    fn options(self, app: &App) -> Vec<(&'static str, bool)> {
        let ds = &app.device_state;
        match self {
            AutoRow::Position => vec![
                ("Near", ds.auto_position == MicPosition::Near),
                ("Far", ds.auto_position == MicPosition::Far),
            ],
            AutoRow::Tone => vec![
                ("Dark", ds.auto_tone == AutoTone::Dark),
                ("Natural", ds.auto_tone == AutoTone::Natural),
                ("Bright", ds.auto_tone == AutoTone::Bright),
            ],
            AutoRow::Gain => vec![
                ("Quiet", ds.auto_gain == AutoGain::Quiet),
                ("Normal", ds.auto_gain == AutoGain::Normal),
                ("Loud", ds.auto_gain == AutoGain::Loud),
            ],
            AutoRow::TargetLevel => [AutoGain::Quiet, AutoGain::Normal, AutoGain::Loud]
                .iter()
                .map(|gain| (gain.target_level_label(), ds.auto_gain == *gain))
                .collect(),
            AutoRow::AdaptationRate => vec![
                ("Slow", !ds.adaptation_rate_fast),
                ("Fast", ds.adaptation_rate_fast),
            ],
        }
    }
}

/// Renders the Auto Level sub-controls, one `rows` entry per line.
///
/// Each row shows all options for that setting as a `segmented_span()` strip;
/// the focused row's label takes the focus colour.
fn draw_auto_controls(f: &mut UiFrame, app: &App, area: Rect, rows: &[AutoRow]) {
    let any_focused = rows.iter().any(|row| app.focus == row.focus());
    let block = focus_block("Auto Level Controls", any_focused);
    let inner_area = block.inner(area);
    f.render_widget(block, area);

    // Horizontal padding only: vertical padding cost two rows and squeezed the
    // Tone row out of 30-row terminals.
    let inner_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints(vec![Constraint::Length(1); rows.len()])
        .horizontal_margin(1)
        .split(inner_area);
    control_rows(f, area, &inner_rows, rows.iter().map(|row| row.focus()));
    // Options start in one column: pad every label to the longest plus a space.
    let label_width = rows.iter().map(|row| row.label().len()).max().unwrap_or(0) + 1;

    for (row, row_area) in rows.iter().zip(inner_rows.iter()) {
        let focused = app.focus == row.focus();
        let label = Span::styled(
            format!("{:<label_width$}", row.label()),
            Style::default().fg(if focused { C_FOCUS } else { C_DIM }),
        );
        let spans = option_strip(f, row.focus(), *row_area, label, &row.options(app));
        let line = with_hint(spans, focused, "  [Enter] cycle", row_area.width);
        f.render_widget(Paragraph::new(line), *row_area);
    }
}

/// One segment of a MOTIV-style segmented control: the active option is a
/// black-on-lime pill, the others gray segments. Push them with no gap between
/// so they read as one strip.
fn segmented_span(label: &str, active: bool) -> Span<'static> {
    let style = if active {
        Style::default()
            .fg(Color::Black)
            .bg(C_ACCENT)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(C_TEXT).bg(C_BORDER)
    };
    Span::styled(format!(" {label} "), style)
}

/// The Enter presses that cycle a control from its `active` option (`None`
/// when none is, as for a custom Mic Preset) to option `index` of `count`, in
/// drawn order, for `Target::Pill`. With none active, the first press selects
/// the first option.
fn presses_to(index: usize, active: Option<usize>, count: usize) -> usize {
    match active {
        Some(active) => (index + count - active) % count,
        None => index + 1,
    }
}

/// `label` followed by a `segmented_span()` strip of `options` (each label and
/// whether it is the current value), drawn from the left of `row`. Each pill
/// is a click target for `focus` (`Target::Pill`, `presses_to()`), so a click
/// selects the pill clicked.
fn option_strip(
    f: &mut UiFrame,
    focus: Focus,
    row: Rect,
    label: Span<'static>,
    options: &[(&str, bool)],
) -> Vec<Span<'static>> {
    let active = options.iter().position(|(_, active)| *active);
    let mut x = row.x.saturating_add(label.width() as u16);
    let mut spans = vec![label];
    for (index, (text, is_active)) in options.iter().enumerate() {
        let pill = segmented_span(text, *is_active);
        let width = pill.width() as u16;
        f.pill(
            Rect::new(x, row.y, width, 1).intersection(row),
            focus,
            presses_to(index, active, options.len()),
        );
        x = x.saturating_add(width);
        spans.push(pill);
    }
    spans
}

/// Renders the manual Gain gauge, shared by every model. The locked styling
/// follows `App::gain_locked()`, the same check that makes adjust_focused() refuse ←/→.
fn draw_gain_gauge(f: &mut UiFrame, app: &App, area: Rect) {
    f.control(area, Focus::Gain);
    let gain_focused = app.focus == Focus::Gain;
    let gain = app.device_state.gain_tenths;
    let max = app.device_model.max_gain_tenths();
    let gain_locked = app.gain_locked();
    let title = with_hint(
        vec![
            Span::styled("  Gain  ", focused_style(gain_focused)),
            Span::styled(
                format!(" {} ", format_gain(gain)),
                Style::default()
                    .fg(if gain_locked { C_DIM } else { C_TEXT })
                    .add_modifier(Modifier::BOLD),
            ),
        ],
        gain_focused,
        if gain_locked {
            "  🔒 locked"
        } else {
            "  ◄ ► or ←→ to adjust"
        },
        area.width.saturating_sub(2),
    );
    let gauge = Gauge::default()
        .block(focus_border(gain_focused).title(title))
        .gauge_style(
            Style::default()
                .fg(if gain_locked { C_DISABLED } else { C_ACCENT })
                .bg(C_SURFACE)
                .add_modifier(if gain_focused {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
        )
        .ratio((f64::from(gain) / f64::from(max)).clamp(0.0, 1.0))
        .label(format!("{} / {}", format_gain(gain), format_gain(max)));
    f.render_widget(gauge, area);
}

/// Mode and Mute side by side, the first row of every model's Main tab.
fn draw_mode_mute_row(f: &mut UiFrame, app: &App, area: Rect) {
    let [mode, mute] = Layout::horizontal([Constraint::Fill(2), Constraint::Fill(1)]).areas(area);
    draw_mode_block(f, app, mode);
    draw_mute_block(f, app, mute);
}

/// Renders the Input Mode block (Manual / Auto toggle only).
fn draw_mode_block(f: &mut UiFrame, app: &App, area: Rect) {
    f.control(area, Focus::Mode);
    let focused = app.focus == Focus::Mode;

    let mode = app.device_state.mode;
    let block = focus_block("Input Mode", focused);
    let (auto, manual) = (InputMode::Auto.to_string(), InputMode::Manual.to_string());
    let spans = option_strip(
        f,
        Focus::Mode,
        block.inner(area),
        Span::styled("Mode:  ", Style::default().fg(C_DIM)),
        &[
            (&auto, mode == InputMode::Auto),
            (&manual, mode == InputMode::Manual),
        ],
    );
    let line = with_hint(spans, focused, "  [Enter] toggle", block.inner(area).width);
    f.render_widget(Paragraph::new(line).block(block), area);
}

/// Renders the Mute block as a standalone control. Mute is independent of
/// input mode — it silences output regardless of Manual or Auto state.
fn draw_mute_block(f: &mut UiFrame, app: &App, area: Rect) {
    f.control(area, Focus::Mute);
    let focused = app.focus == Focus::Mute;
    let muted = app.device_state.muted;

    let block = alert_block("Mute", focused, muted.then_some(C_ERROR));
    let line = with_hint(
        vec![
            Span::styled("Mute:  ", Style::default().fg(C_DIM)),
            // Muted is the alert state, red like the block and the Summary's YES.
            if muted {
                bool_span(true).patch_style(Style::default().fg(C_ERROR))
            } else {
                bool_span(false)
            },
        ],
        focused,
        "  [Enter] toggle",
        block.inner(area).width,
    );
    f.render_widget(Paragraph::new(line).block(block), area);
}

// prismblue, brighter than Monitor Mix blue, to tell Mic Level and Playback Level apart at a glance.
const C_PLAYBACK_LEVEL: Color = Color::Rgb(65, 211, 248);

/// Renders the Monitor Mix block. Models with two monitor levels
/// (`has_playback_mix()`) get MOTIV's Mic Level and Playback Level rows and
/// need 4 rows of `area`; the rest get one mic ↔ playback balance gauge in 3.
fn draw_monitor_mix_gauge(f: &mut UiFrame, app: &App, area: Rect) {
    if app.device_model.has_playback_mix() {
        draw_monitor_levels(f, app, area);
        return;
    }
    f.control(area, Focus::MonitorMix);
    let mix = app.device_state.monitor_mix;
    let mix_gauge = Gauge::default()
        .block(focus_block(
            MONITOR_MIX_TITLE,
            app.focus == Focus::MonitorMix,
        ))
        .gauge_style(Style::default().fg(C_BLUE).bg(C_SURFACE))
        .ratio(mix as f64 / 100.0)
        .label(format!("Mic ◄─{mix:3}%─► Playback"));
    f.render_widget(mix_gauge, area);
}

/// Mic Level and Playback Level rows in one block, laid out as in MOTIV.
fn draw_monitor_levels(f: &mut UiFrame, app: &App, area: Rect) {
    let levels = [
        (
            "Mic Level",
            Focus::MonitorMix,
            app.device_state.monitor_mix,
            C_BLUE,
        ),
        (
            "Playback Level",
            Focus::PlaybackMix,
            app.device_state.playback_mix,
            C_PLAYBACK_LEVEL,
        ),
    ];
    let block = focus_block(
        MONITOR_MIX_TITLE,
        levels.iter().any(|level| app.focus == level.1),
    );
    let inner_area = block.inner(area);
    f.render_widget(block, area);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1); 2])
        .horizontal_margin(1)
        .split(inner_area);
    // The whole block takes clicks, as the single-gauge Monitor Mix does.
    control_rows(f, area, &rows, levels.iter().map(|level| level.1));
    let label_width = levels.iter().map(|level| level.0.len()).max().unwrap_or(0) as u16 + 2;
    for ((label, focus, level, color), row_area) in levels.into_iter().zip(rows.iter()) {
        let [label_area, gauge_area] =
            Layout::horizontal([Constraint::Length(label_width), Constraint::Min(0)])
                .areas(*row_area);
        let label_color = if app.focus == focus { C_FOCUS } else { C_DIM };
        f.render_widget(
            Paragraph::new(Span::styled(label, Style::default().fg(label_color))),
            label_area,
        );
        // An unread Playback Level (MV6, #99) holds a default: never draw it as a level.
        if focus == Focus::PlaybackMix && app.playback_unread() {
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("Unknown", Style::default().fg(C_WARN)),
                    Span::styled("  🔒 Unavailable", Style::default().fg(C_DIM)),
                ])),
                gauge_area,
            );
            continue;
        }
        let gauge = Gauge::default()
            .gauge_style(Style::default().fg(color).bg(C_SURFACE))
            .ratio(level as f64 / 100.0)
            .label(format!("{level:3}%"));
        f.render_widget(gauge, gauge_area);
    }
}

const MONITOR_MIX_TITLE: &str = "Monitor Mix";

/// Renders the Phantom Power block as a standalone control.
/// Used by Gen 2 main tab and MVX2U via draw_main_shared.
fn draw_phantom_block(f: &mut UiFrame, app: &App, area: Rect) {
    f.control(area, Focus::Phantom);
    let ph_focused = app.focus == Focus::Phantom;
    let phantom_p = Paragraph::new(Line::from(vec![
        Span::styled("48V:  ", Style::default().fg(C_DIM)),
        bool_span(app.device_state.phantom_power),
        Span::styled(
            if ph_focused {
                "  ⚠ Off before ribbon mics!"
            } else {
                ""
            },
            Style::default().fg(C_WARN),
        ),
    ]))
    .block(focus_block("Phantom Power", ph_focused));
    f.render_widget(phantom_p, area);
}

/// Renders the Gain Lock block, on models with `has_gain_lock()`.
fn draw_gain_lock_block(f: &mut UiFrame, app: &App, area: Rect) {
    f.control(area, Focus::GainLock);
    let lock_focused = app.focus == Focus::GainLock;
    let gain_locked = app.device_state.mv6_gain_locked;
    let lock_icon = if gain_locked { "🔒" } else { "🔓" };
    let block = alert_block("Gain Lock", lock_focused, gain_locked.then_some(C_WARN));
    let line = with_hint(
        vec![
            Span::styled(
                format!("{lock_icon}  Gain Lock:  "),
                Style::default().fg(C_DIM),
            ),
            if gain_locked {
                Span::styled(
                    "LOCKED",
                    Style::default().fg(C_WARN).add_modifier(Modifier::BOLD),
                )
            } else {
                Span::styled("Unlocked", Style::default().fg(C_TEXT))
            },
        ],
        lock_focused,
        "  [Enter] toggle",
        block.inner(area).width,
    );
    f.render_widget(Paragraph::new(line).block(block), area);
}

/// Renders the controls shared by both Manual and Auto layouts that follow
/// the mode-specific top section: Level Meter, Monitor Mix, Phantom Power,
/// Config Lock.
///
/// Control order follows the signal chain: observe the level produced by the
/// gain you just set, adjust monitoring, then the rarely-changed setup
/// controls (phantom, lock) at the bottom.
///
/// `rows` must have at least 4 elements (indices 0–3).
fn draw_main_shared(f: &mut UiFrame, app: &App, rows: &[Rect]) {
    assert!(
        rows.len() >= 4,
        "draw_main_shared requires at least 4 row slots, got {}",
        rows.len()
    );
    // ── Level Meter ───────────────────────────────────────────────────────────
    draw_meter(f, app, rows[0]);

    // ── Monitor Mix ───────────────────────────────────────────────────────────
    draw_monitor_mix_gauge(f, app, rows[1]);

    // ── Phantom Power ─────────────────────────────────────────────────────────
    draw_phantom_block(f, app, rows[2]);

    // ── Config Lock ───────────────────────────────────────────────────────────
    draw_config_lock_block(f, app, rows[3]);
}

/// Renders the Config Lock block. Used by MVX2U Gen 1 (via draw_main_shared) and MV7.
fn draw_config_lock_block(f: &mut UiFrame, app: &App, area: Rect) {
    f.control(area, Focus::Lock);
    let lock_focused = app.focus == Focus::Lock;
    let locked = app.device_state.locked;
    let lock_icon = if locked { "🔒" } else { "🔓" };
    let block = alert_block("Config Lock", lock_focused, locked.then_some(C_WARN));
    let line = with_hint(
        vec![
            Span::styled(
                format!("{lock_icon}  Config Lock:  "),
                Style::default().fg(C_DIM),
            ),
            if locked {
                Span::styled(
                    "LOCKED",
                    Style::default().fg(C_WARN).add_modifier(Modifier::BOLD),
                )
            } else {
                Span::styled("Unlocked", Style::default().fg(C_TEXT))
            },
            if locked && !lock_focused {
                Span::styled("  ⚠ Changes ignored", Style::default().fg(C_WARN))
            } else {
                Span::raw("")
            },
        ],
        lock_focused,
        "  [Enter] toggle",
        block.inner(area).width,
    );
    f.render_widget(Paragraph::new(line).block(block), area);
}

/// Rows of the Main tab's Summary, in display order. Models list the rows they
/// have in `summary_rows()` in this order (a test checks it), so a setting sits
/// in the same place on every model: Main-tab settings in left-column order,
/// then the sound settings in EQ and Dynamics tab order, then Reverb and LED.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SummaryRow {
    Mode,
    Muted,
    Gain,
    GainLock,
    Position,
    AutoGain,
    TargetLevel,
    Adaptation,
    Phantom,
    ConfigLock,
    MicPreset,
    Tone,
    Eq,
    Limiter,
    Compressor,
    Denoiser,
    PopperStopper,
    MuteButton,
    Hpf,
    ReverbOutput,
    ReverbMonitor,
    ReverbType,
    ReverbIntensity,
    LiveMeter,
    NightMode,
}

impl SummaryRow {
    /// Label, padded so the colons line up.
    fn label(self) -> &'static str {
        match self {
            SummaryRow::Mode => "Mode        : ",
            SummaryRow::Muted => "Muted       : ",
            SummaryRow::Gain => "Gain        : ",
            SummaryRow::GainLock => "Gain Lock   : ",
            SummaryRow::Position => "Position    : ",
            SummaryRow::AutoGain => "Auto Gain   : ",
            SummaryRow::TargetLevel => "Target Level: ",
            SummaryRow::Adaptation => "Adaptation  : ",
            SummaryRow::Phantom => "Phantom     : ",
            SummaryRow::ConfigLock => "Config Lock : ",
            SummaryRow::MicPreset => "Mic Preset  : ",
            SummaryRow::Tone => "Tone        : ",
            SummaryRow::Eq => "EQ          : ",
            SummaryRow::Limiter => "Limiter     : ",
            SummaryRow::Compressor => "Compressor  : ",
            SummaryRow::Denoiser => "Denoiser    : ",
            SummaryRow::PopperStopper => "Pop. Stopper: ",
            SummaryRow::MuteButton => "Mute Button : ",
            SummaryRow::Hpf => "HPF         : ",
            SummaryRow::ReverbOutput => "Reverb Out  : ",
            SummaryRow::ReverbMonitor => "Reverb Mon  : ",
            SummaryRow::ReverbType => "Reverb Type : ",
            SummaryRow::ReverbIntensity => "Reverb Int. : ",
            SummaryRow::LiveMeter => "Live Meter  : ",
            SummaryRow::NightMode => "Night Mode  : ",
        }
    }

    /// Group for the blank line between Main, sound and Reverb/LED rows.
    fn group(self) -> u8 {
        match self {
            SummaryRow::Mode
            | SummaryRow::Muted
            | SummaryRow::Gain
            | SummaryRow::GainLock
            | SummaryRow::Position
            | SummaryRow::AutoGain
            | SummaryRow::TargetLevel
            | SummaryRow::Adaptation
            | SummaryRow::Phantom
            | SummaryRow::ConfigLock
            | SummaryRow::MicPreset => 0,
            SummaryRow::Tone
            | SummaryRow::Eq
            | SummaryRow::Limiter
            | SummaryRow::Compressor
            | SummaryRow::Denoiser
            | SummaryRow::PopperStopper
            | SummaryRow::MuteButton
            | SummaryRow::Hpf => 1,
            SummaryRow::ReverbOutput
            | SummaryRow::ReverbMonitor
            | SummaryRow::ReverbType
            | SummaryRow::ReverbIntensity
            | SummaryRow::LiveMeter
            | SummaryRow::NightMode => 2,
        }
    }
}

/// The Summary rows a model has, in `SummaryRow` declaration order.
fn summary_rows(model: DeviceModel) -> &'static [SummaryRow] {
    use SummaryRow as R;
    match model {
        DeviceModel::Mvx2u => &[
            R::Mode,
            R::Muted,
            R::Gain,
            R::Position,
            R::AutoGain,
            R::Phantom,
            R::ConfigLock,
            R::Tone,
            R::Eq,
            R::Limiter,
            R::Compressor,
            R::Hpf,
        ],
        DeviceModel::Mvx2uGen2 => &[
            R::Mode,
            R::Muted,
            R::Gain,
            R::GainLock,
            R::Phantom,
            R::Tone,
            R::Eq,
            R::Limiter,
            R::Compressor,
            R::Denoiser,
            R::PopperStopper,
            R::Hpf,
        ],
        DeviceModel::Mv6 => &[
            R::Mode,
            R::Muted,
            R::Gain,
            R::GainLock,
            R::Tone,
            R::Denoiser,
            R::PopperStopper,
            R::MuteButton,
            R::Hpf,
        ],
        DeviceModel::Mv6Gen2 => &[
            R::Mode,
            R::Muted,
            R::Gain,
            R::GainLock,
            R::TargetLevel,
            R::Adaptation,
            R::MicPreset,
            R::Tone,
            R::Denoiser,
            R::PopperStopper,
            R::MuteButton,
            R::Hpf,
        ],
        DeviceModel::Mv7 => &[
            R::Mode,
            R::Muted,
            R::Gain,
            R::Position,
            R::ConfigLock,
            R::Tone,
            R::Eq,
            R::Limiter,
            R::Compressor,
            R::LiveMeter,
            R::NightMode,
        ],
        DeviceModel::Mv7Plus => &[
            R::Mode,
            R::Muted,
            R::Gain,
            R::Tone,
            R::Limiter,
            R::Compressor,
            R::Denoiser,
            R::PopperStopper,
            R::MuteButton,
            R::Hpf,
            R::ReverbOutput,
            R::ReverbMonitor,
            R::ReverbType,
            R::ReverbIntensity,
        ],
    }
}

/// Whether Auto Level takes this setting over on the model, so the Summary
/// shows "auto" instead of the stored value.
fn summary_auto_managed(model: DeviceModel, row: SummaryRow) -> bool {
    match model {
        DeviceModel::Mvx2u => matches!(
            row,
            SummaryRow::Eq | SummaryRow::Hpf | SummaryRow::Limiter | SummaryRow::Compressor
        ),
        DeviceModel::Mvx2uGen2 => matches!(row, SummaryRow::Limiter | SummaryRow::Compressor),
        DeviceModel::Mv7 => matches!(
            row,
            SummaryRow::Eq | SummaryRow::Limiter | SummaryRow::Compressor
        ),
        DeviceModel::Mv6 | DeviceModel::Mv6Gen2 | DeviceModel::Mv7Plus => false,
    }
}

/// The Tone slider's value: "Natural", or how far it leans either way.
fn tone_label(tone: i8) -> String {
    let pct = i32::from(tone) * 10;
    if pct < 0 {
        format!("{}% Dark", pct.abs())
    } else if pct > 0 {
        format!("{pct}% Bright")
    } else {
        "Natural".to_string()
    }
}

/// A row's value, or None when the row doesn't apply in the current mode.
fn summary_value(ds: &DeviceState, model: DeviceModel, row: SummaryRow) -> Option<Span<'static>> {
    let manual = ds.mode == InputMode::Manual;
    let text = |value: String| Span::styled(value, Style::default().fg(C_TEXT));
    let on_off = |on: bool| {
        if on {
            Span::styled("ON", Style::default().fg(C_SUCCESS))
        } else {
            Span::styled("OFF", Style::default().fg(C_DIM))
        }
    };
    let lock = |locked: bool| {
        if locked {
            Span::styled("LOCKED", Style::default().fg(C_WARN))
        } else {
            Span::styled("Unlocked", Style::default().fg(C_TEXT))
        }
    };
    if !manual && summary_auto_managed(model, row) {
        return Some(Span::styled("auto", Style::default().fg(C_DIM)));
    }
    let span = match row {
        SummaryRow::Mode => text(ds.mode.to_string()),
        SummaryRow::Muted => {
            if ds.muted {
                Span::styled("YES", Style::default().fg(C_ERROR))
            } else {
                Span::styled("NO", Style::default().fg(C_DIM))
            }
        }
        SummaryRow::Gain if manual => text(format_gain(ds.gain_tenths)),
        SummaryRow::GainLock if manual => lock(ds.mv6_gain_locked),
        SummaryRow::Position if !manual => text(ds.auto_position.to_string()),
        SummaryRow::AutoGain if !manual => text(ds.auto_gain.to_string()),
        SummaryRow::TargetLevel if !manual => text(ds.auto_gain.target_level_label().to_string()),
        SummaryRow::Adaptation if !manual => text(
            if ds.adaptation_rate_fast {
                "Fast"
            } else {
                "Slow"
            }
            .to_string(),
        ),
        SummaryRow::Gain
        | SummaryRow::GainLock
        | SummaryRow::Position
        | SummaryRow::AutoGain
        | SummaryRow::TargetLevel
        | SummaryRow::Adaptation => return None,
        SummaryRow::Phantom => {
            if ds.phantom_power {
                Span::styled("48V ON", Style::default().fg(C_SUCCESS))
            } else {
                Span::styled("OFF", Style::default().fg(C_DIM))
            }
        }
        SummaryRow::ConfigLock => lock(ds.locked),
        SummaryRow::MicPreset => text(
            MicPreset::matching(ds)
                .map_or("Custom", MicPreset::label)
                .to_string(),
        ),
        SummaryRow::Tone => match model {
            // Auto Level's Dark / Natural / Bright; manual mode has the EQ instead.
            DeviceModel::Mvx2u | DeviceModel::Mv7 if manual => return None,
            DeviceModel::Mvx2u | DeviceModel::Mv7 => text(ds.auto_tone.to_string()),
            // The Gen 2's Tone slider is an Auto Level control; manual has the EQ.
            DeviceModel::Mvx2uGen2 if manual => return None,
            DeviceModel::Mv6Gen2 if ds.tone_advanced => text("5-band EQ".to_string()),
            DeviceModel::Mvx2uGen2
            | DeviceModel::Mv6
            | DeviceModel::Mv6Gen2
            | DeviceModel::Mv7Plus => text(tone_label(ds.tone)),
        },
        SummaryRow::Eq => match model {
            // In full it is cut below 109 columns; the EQ tab spells it out.
            DeviceModel::Mv7 => text(match ds.eq_preset {
                EqPreset::HighPassPresenceBoost => "HP + Presence".to_string(),
                EqPreset::Flat | EqPreset::HighPass | EqPreset::PresenceBoost => {
                    ds.eq_preset.to_string()
                }
            }),
            // The Gen 2's 5-band EQ has no master bypass, and applies in Manual
            // mode only (Auto mode has the Tone slider instead).
            DeviceModel::Mvx2uGen2 if !manual => return None,
            DeviceModel::Mvx2uGen2 => text(
                if ds.eq_bands.iter().all(|band| band.gain_db == 0) {
                    "Flat"
                } else {
                    "Custom"
                }
                .to_string(),
            ),
            DeviceModel::Mvx2u | DeviceModel::Mv6 | DeviceModel::Mv6Gen2 | DeviceModel::Mv7Plus => {
                if ds.eq_enabled {
                    Span::styled("Enabled", Style::default().fg(C_SUCCESS))
                } else {
                    Span::styled("Bypass", Style::default().fg(C_DIM))
                }
            }
        },
        SummaryRow::Limiter => match ds.limiter_enabled {
            Some(enabled) => on_off(enabled),
            None => Span::styled("Unknown", Style::default().fg(C_WARN)),
        },
        SummaryRow::Compressor => text(ds.compressor.to_string()),
        SummaryRow::Denoiser => {
            if ds.denoiser_enabled && model.has_denoiser_level() {
                Span::styled(
                    format!("ON ({}%)", ds.denoiser_level),
                    Style::default().fg(C_SUCCESS),
                )
            } else {
                on_off(ds.denoiser_enabled)
            }
        }
        SummaryRow::PopperStopper => on_off(ds.popper_stopper_enabled),
        SummaryRow::MuteButton => match ds.mute_button_needs_firmware(model) {
            // "Needs firmware …" would be cut at 80x24; the card says it in full.
            Some(firmware) => text(format!("Needs {firmware}+")),
            None => mute_btn_span(ds.mute_btn_disabled),
        },
        SummaryRow::Hpf => text(ds.hpf.to_string()),
        SummaryRow::ReverbOutput => on_off(ds.reverb_on_output),
        SummaryRow::ReverbMonitor => on_off(ds.reverb_monitoring),
        SummaryRow::ReverbType => text(ds.reverb_type.to_string()),
        SummaryRow::ReverbIntensity => text(format!("{}%", ds.reverb_intensity)),
        SummaryRow::LiveMeter => on_off(ds.led_live_meter),
        SummaryRow::NightMode => on_off(ds.led_night_mode),
    };
    Some(span)
}

fn draw_main_right(f: &mut UiFrame, app: &App, area: Rect) {
    if let Some(check) = &app.gain_check
        && app.device_state.mode == InputMode::Manual
    {
        draw_gain_check_card(f, app, check, area);
        return;
    }
    let mut lines = vec![Line::from("")];
    let mut last_group = None;
    for &row in summary_rows(app.device_model) {
        let Some(value) = summary_value(&app.device_state, app.device_model, row) else {
            continue;
        };
        if last_group.is_some_and(|group| group != row.group()) {
            lines.push(Line::from(""));
        }
        last_group = Some(row.group());
        lines.push(Line::from(vec![
            Span::styled(row.label(), Style::default().fg(C_DIM)),
            value,
        ]));
    }

    let p = Paragraph::new(lines)
        .block(card_block("Summary", false))
        .style(Style::default().bg(C_BG));
    f.render_widget(p, area);
}

/// The gain check in place of the Summary, from the Level meter's Enter until
/// Esc: the countdown while it listens, then the loudest peak, the target,
/// and what to do. "Now" follows the gain as the user sets it.
fn draw_gain_check_card(f: &mut UiFrame, app: &App, check: &GainCheck, area: Rect) {
    use crate::gain_check::{Advice, TARGET_PEAK_X10};

    let dim = Style::default().fg(C_DIM);
    let value = Style::default().fg(C_TEXT).add_modifier(Modifier::BOLD);
    let dbfs = |x10: Option<i32>| match x10 {
        Some(x10) => format!("{} dBFS", format_dbfs(x10)),
        None => "---".to_string(),
    };
    let row = |label: &'static str, text: String, style: Style| {
        Line::from(vec![
            Span::styled(format!("{label:<14}"), dim),
            Span::styled(text, style),
        ])
    };
    let note = |text: &'static str, color: Color| {
        Line::from(Span::styled(text, Style::default().fg(color)))
    };
    let target = row("Aiming for", dbfs(Some(TARGET_PEAK_X10)), value);
    let mut lines = vec![Line::from("")];
    match check {
        GainCheck::Listening(listening) => {
            let now = app.meter_clock.unwrap_or_else(std::time::Instant::now);
            lines.extend([
                Line::from(Span::styled(
                    "Speak normally, as when you record.",
                    Style::default().fg(C_TEXT),
                )),
                Line::from(""),
                row(
                    "Time left",
                    format!("{} s", listening.seconds_left(now)),
                    Style::default().fg(C_ACCENT).add_modifier(Modifier::BOLD),
                ),
                row("Loudest yet", dbfs(listening.loudest_x10), value),
                target,
                Line::from(""),
                note("[Esc] cancel", C_DIM),
            ]);
        }
        GainCheck::Done(outcome) => {
            lines.push(if outcome.clipping() {
                row(
                    "Clipping at",
                    dbfs(outcome.loudest_x10),
                    Style::default().fg(C_ERROR).add_modifier(Modifier::BOLD),
                )
            } else {
                row("Loudest peak", dbfs(outcome.loudest_x10), value)
            });
            lines.extend([target, Line::from("")]);
            let gain = app.device_state.gain_tenths;
            // Advice about the gain it was heard at, not about another one
            // (a suggested gain stays, and its "Now" row follows the gain).
            let outdated = gain != outcome.gain_tenths;
            let default_input = "Heard the default input: is it the Shure?";
            match outcome.advice {
                Advice::Good | Advice::AtLimit { .. } if outdated => {
                    lines.push(note("Gain changed: check again.", C_DIM));
                }
                Advice::Change(suggested) => {
                    lines.extend([
                        row("Try Gain", format_gain(suggested), value),
                        row("Now", format_gain(gain), value),
                    ]);
                    if app.gain_locked() {
                        lines.push(note("Turn Gain Lock off first.", C_WARN));
                    }
                    lines.push(match (gain == suggested, outcome.own_input) {
                        (true, _) => note("Set. Check again to confirm.", C_DIM),
                        (false, true) => note("Set it on Gain with ←→, then check again.", C_DIM),
                        // The suggestion may be for another mic altogether.
                        (false, false) => note(default_input, C_WARN),
                    });
                }
                Advice::Good => lines.push(note("Gain looks right.", C_SUCCESS)),
                Advice::AtLimit { raise: true } => {
                    lines.push(note(
                        "Gain is at its maximum: move closer to the mic.",
                        C_WARN,
                    ));
                }
                Advice::AtLimit { raise: false } => {
                    lines.push(note("Gain is at 0 dB: move back from the mic.", C_WARN));
                }
                Advice::NoSignal => lines.push(note(
                    match app.meter_input {
                        Some(MeterInput::Device(_)) => {
                            "Heard nothing. Check the mic's input volume in your sound settings."
                        }
                        Some(MeterInput::Default) | None => {
                            "Heard nothing. Is the Shure your system's default input?"
                        }
                    },
                    C_WARN,
                )),
            }
            // "Good" or a limit heard on another mic says nothing of this one.
            match outcome.advice {
                Advice::Good | Advice::AtLimit { .. } if !outcome.own_input && !outdated => {
                    lines.push(note(default_input, C_WARN));
                }
                Advice::Good | Advice::AtLimit { .. } | Advice::Change(_) | Advice::NoSignal => {}
            }
            lines.extend([Line::from(""), note("[g] check again  [Esc] close", C_DIM)]);
        }
    }
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: true })
            .block(card_block("Gain check", false))
            .style(Style::default().bg(C_BG)),
        area,
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// dBFS Level Meter
// ─────────────────────────────────────────────────────────────────────────────

/// Tick labels placed on the dB ruler, from quietest to loudest.
/// Each entry is `(db_value, label_str)`. We only include marks that fit
/// cleanly without overlapping — spacing is validated at render time.
const RULER_MARKS: &[(i32, &str)] = &[
    (-60, "-60"),
    (-48, "-48"),
    (-36, "-36"),
    (-24, "-24"),
    (-12, "-12"),
    (0, "0"),
];

/// Format a dBFS reading (in tenths of a dB) for the Level meter and Gain
/// check: negative below full scale (`-12.5`), unsigned at full scale (`0.0`),
/// and signed above full scale (`+1.5` on a float stream).
fn format_dbfs(x10: i32) -> String {
    let db = f64::from(x10) / 10.0;
    if x10 > 0 {
        format!("+{db:.1}")
    } else {
        format!("{db:.1}")
    }
}

/// Return the colour for a dBFS reading using standard metering zones:
/// green < -12, amber -12 to -3, red ≥ -3.
fn meter_color(dbfs: f32) -> Color {
    if dbfs >= -3.0 {
        C_ERROR
    } else if dbfs >= -12.0 {
        C_WARN
    } else {
        C_SUCCESS
    }
}

/// Build the dB ruler string for `inner_width` characters (bar area without borders).
///
/// Each label in `RULER_MARKS` is positioned proportionally between
/// `METER_FLOOR_DB` (left edge) and 0 dBFS (right edge). Labels that would
/// overflow or overlap a previously placed label are skipped silently.
fn build_ruler(inner_width: usize) -> String {
    use crate::meter::METER_FLOOR_DB;
    let floor = METER_FLOOR_DB as i32; // -60

    let mut chars: Vec<char> = vec![' '; inner_width];

    for &(db, label) in RULER_MARKS {
        // Map db → column: 0 % at left (-60 dB), 100 % at right (0 dB).
        let ratio = (db - floor) as f32 / (0 - floor) as f32;
        // Centre the label on its column position.
        let center = (ratio * inner_width as f32).round() as isize;
        let half = label.len() as isize / 2;
        // Clamp into the row so the end labels ("-60", "0") sit flush with its edges.
        let col_start = (center - half)
            .min(inner_width as isize - label.len() as isize)
            .max(0) as usize;
        let col_end = col_start + label.len();

        if col_end > inner_width {
            continue; // would overflow — skip
        }
        // Skip if any target cell is already occupied.
        if chars[col_start..col_end].iter().any(|&c| c != ' ') {
            continue;
        }
        for (i, ch) in label.chars().enumerate() {
            chars[col_start + i] = ch;
        }
    }

    chars.into_iter().collect()
}

/// The Level meter's frame, `width` wide. Focused (Manual mode only), it is
/// the gain check's control, with the key that starts or cancels a check.
fn meter_block(app: &App, width: u16) -> Block<'static> {
    let focused = app.focus == Focus::GainCheck;
    let hint = if app.gain_check_listening().is_some() {
        "  [Enter] cancel"
    } else {
        "  [Enter] gain check"
    };
    let title = with_hint(
        vec![Span::styled("  Level  ", focused_style(focused))],
        focused,
        hint,
        width.saturating_sub(2),
    );
    focus_border(focused).title(title)
}

fn draw_meter(f: &mut UiFrame, app: &App, area: Rect) {
    use crate::meter::{METER_FLOOR_DB, METER_SILENT};

    // ── Read from rolling windows ─────────────────────────────────────────────
    // Both values come from the shared PeakWindow; fall back to METER_SILENT
    // when the lock is unavailable (should never happen in practice) or the
    // window holds nothing recent (no callbacks yet, or the stream stopped).
    // In Manual mode the meter is also the gain check's control.
    if app.device_state.mode == InputMode::Manual {
        f.control(area, Focus::GainCheck);
    }
    let now = app.meter_clock.unwrap_or_else(std::time::Instant::now);
    let (short_raw, long_raw) = if app.demo_mode {
        (METER_SILENT, METER_SILENT)
    } else {
        match app.peak_window.try_lock() {
            Ok(pw) => (
                pw.short.max(now).unwrap_or(METER_SILENT),
                pw.long.max(now).unwrap_or(METER_SILENT),
            ),
            Err(_) => (METER_SILENT, METER_SILENT),
        }
    };

    // ── Bar reading ───────────────────────────────────────────────────────────
    // Without data (demo mode, no audio yet, or the device unplugged) the bar
    // is empty but keeps the same layout, peak box and ruler included.
    let (bar_label, bar_color, bar_ratio) = if short_raw == METER_SILENT {
        let label = if app.demo_mode { "no device" } else { "---" };
        (label.to_string(), C_DIM, 0.0)
    } else {
        let short_db = short_raw as f32 / 10.0;
        let floor = METER_FLOOR_DB;
        (
            format!("{} dBFS", format_dbfs(short_raw)),
            meter_color(short_db),
            ((short_db - floor) / (0.0 - floor)).clamp(0.0, 1.0) as f64,
        )
    };

    // ── Layout: bar + peak box on top row, ruler below ────────────────────────
    //
    //  ┌─ Level ──────────────────────────────┐ ┌─────────┐
    //  │ ████████████████░░░░  -12.3 dBFS     │ │pk -8.1  │
    //  │ -60      -36      -12    0            │ └─────────┘
    //  └──────────────────────────────────────┘
    //
    // Vertical split: top row = gauge + peak box, bottom row = ruler.
    let rows = ratatui::layout::Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // bar + peak box row (with borders)
            Constraint::Length(1), // ruler row (no border, sits flush below)
        ])
        .split(area);

    // Horizontal split of the top row: bar on left, peak readout on right.
    let cols = ratatui::layout::Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(0), Constraint::Length(11)])
        .split(rows[0]);

    // ── Bar gauge ─────────────────────────────────────────────────────────────
    let gauge = Gauge::default()
        .block(meter_block(app, cols[0].width))
        .gauge_style(Style::default().fg(bar_color).bg(C_SURFACE))
        .ratio(bar_ratio)
        .label(bar_label);
    f.render_widget(gauge, cols[0]);

    // ── Peak-hold numeric readout (long window) ───────────────────────────────
    let (hold_text, hold_color) = if long_raw == METER_SILENT {
        ("  ---   ".to_string(), C_DIM)
    } else {
        let long_db = long_raw as f32 / 10.0;
        (format_dbfs(long_raw), meter_color(long_db))
    };
    let readout = Paragraph::new(Line::from(vec![
        Span::styled("pk ", Style::default().fg(C_DIM)),
        Span::styled(
            hold_text,
            Style::default().fg(hold_color).add_modifier(Modifier::BOLD),
        ),
    ]))
    .block(focus_border(false));
    f.render_widget(readout, cols[1]);

    // ── dB ruler ─────────────────────────────────────────────────────────────
    // The ruler sits in rows[1] flush below the bar border. Its inner width
    // must match the bar's inner width: cols[0].width minus 2 border chars,
    // then indented by 1 to align with the bar's left border.
    let bar_inner_width = cols[0].width.saturating_sub(2) as usize;
    let ruler_str = build_ruler(bar_inner_width);

    let ruler = Paragraph::new(Line::from(Span::styled(
        ruler_str,
        Style::default().fg(C_DIM),
    )))
    // 1-char left margin aligns the ruler under the bar (skips the left border char).
    .block(Block::default().padding(ratatui::widgets::Padding::new(1, 0, 0, 0)));
    f.render_widget(ruler, rows[1]);
}

// ─────────────────────────────────────────────────────────────────────────────
// MV6 / MV7+ EQ Tab — Tone control
// ─────────────────────────────────────────────────────────────────────────────
fn draw_mv6_eq_tab(f: &mut UiFrame, app: &App, area: Rect) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(0)])
        .horizontal_margin(1)
        .split(area);
    draw_tone_gauge(f, app, rows[0]);
}

// MV6 Gen 2 EQ: Tone Mode on top, then the Tone slider (Simple) or the 5-band
// editor shared with the MVX2U Gen 2 (Advanced), as MOTIV lays it out.
fn draw_mv6_gen2_eq_tab(f: &mut UiFrame, app: &App, area: Rect) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(0)])
        .horizontal_margin(1)
        .split(area);
    draw_tone_mode_block(f, app, rows[0]);
    if app.device_state.tone_advanced {
        draw_eq_bands(f, app, rows[1]);
    } else {
        draw_tone_gauge(
            f,
            app,
            rows[1].intersection(Rect {
                height: 3,
                ..rows[1]
            }),
        );
    }
}

/// The MV6 Gen 2 Simple / Advanced switch, styled like the Input Mode block.
fn draw_tone_mode_block(f: &mut UiFrame, app: &App, area: Rect) {
    f.control(area, Focus::ToneMode);
    let focused = app.focus == Focus::ToneMode;
    let advanced = app.device_state.tone_advanced;
    let block = focus_block("Tone Mode", focused);
    let spans = option_strip(
        f,
        Focus::ToneMode,
        block.inner(area),
        Span::styled("Tone:  ", Style::default().fg(C_DIM)),
        &[("Simple", !advanced), ("Advanced (5-band EQ)", advanced)],
    );
    let line = with_hint(spans, focused, "  [Enter] toggle", block.inner(area).width);
    f.render_widget(Paragraph::new(line).block(block), area);
}

/// The Tone slider (Dark ↔ Natural ↔ Bright), drawn into a 3-row `area`.
fn draw_tone_gauge(f: &mut UiFrame, app: &App, area: Rect) {
    let ds = &app.device_state;
    let tone_foc = app.focus == Focus::Tone;
    let tone = ds.tone;
    let pct = tone as i32 * 10;
    let tone_label = tone_label(tone);
    let tone_ratio = (tone as f64 + 10.0) / 20.0;

    let tone_gauge = slider_gauge("Tone", &tone_label, tone_foc, C_BLUE, area.width)
        .ratio(tone_ratio)
        .label(format!("Dark ◄─{:+}─► Bright", pct));
    f.control(area, Focus::Tone);
    f.render_widget(tone_gauge, area);
}

// ─────────────────────────────────────────────────────────────────────────────
// Shared Dynamics / Reverb card helpers
//
// Every model's Dynamics tab is assembled from the same two card shapes, so the
// labels, wording, and focus styling live here once instead of being repeated
// per model, and draw_card_grid() lays them out. Adding a model means calling these,
// never copying them.
// ─────────────────────────────────────────────────────────────────────────────

/// The bordered frame shared by every Dynamics/Reverb card.
fn card_block(title: &str, focused: bool) -> Block<'static> {
    focus_block(title, focused).padding(Padding::horizontal(1))
}

/// Draws one card into its area and registers the card's click target.
type CardFn = fn(&mut UiFrame, &App, Rect);

/// Narrower than this, "High-Pass Filter" no longer fits in its card's title.
const MIN_CARD_WIDTH: u16 = 20;

/// Lays `cards` out in reading order, in rows of at least three slots so one
/// to three cards each keep a third of the width. Cards that would be narrower
/// than `MIN_CARD_WIDTH` wrap onto more rows instead.
fn draw_card_grid(f: &mut UiFrame, app: &App, area: Rect, cards: &[CardFn]) {
    let area = area.inner(Margin::new(1, 0));
    let fit = usize::from(area.width / MIN_CARD_WIDTH).max(1);
    let rows = cards.len().div_ceil(fit);
    let per_row = cards.len().div_ceil(rows.max(1)).max(3).min(fit);
    let row_areas = Layout::vertical(vec![Constraint::Ratio(1, rows as u32); rows]).split(area);
    for (row, row_cards) in row_areas.iter().zip(cards.chunks(per_row)) {
        let slots =
            Layout::horizontal(vec![Constraint::Ratio(1, per_row as u32); per_row]).split(*row);
        for (draw_card, slot) in row_cards.iter().zip(slots.iter()) {
            draw_card(f, app, *slot);
        }
    }
}

/// Card for a boolean control toggled with Enter.
///
/// `status_label` is the text in front of the ON/OFF span ("Status: ",
/// "On output: ", …); `description` wraps to the card width.
fn draw_toggle_card(
    f: &mut UiFrame,
    focused: bool,
    title: &str,
    status_label: &str,
    value: bool,
    description: &str,
    area: Rect,
) {
    let status = vec![toggle_status_line(status_label, value)];
    let card = StatusCard {
        title,
        status,
        description,
        hint: "[Enter] toggle",
    };
    draw_status_card(f, focused, card, area);
}

fn toggle_status_line(label: &str, value: bool) -> Line<'_> {
    Line::from(vec![
        Span::styled(label, Style::default().fg(C_DIM)),
        bool_span(value),
    ])
}

/// The parts of a Dynamics card: its status lines (current values), a dim
/// description, and the key hint, which takes the focus colour when focused.
struct StatusCard<'a> {
    title: &'a str,
    status: Vec<Line<'a>>,
    description: &'a str,
    hint: &'a str,
}

fn draw_status_card(f: &mut UiFrame, focused: bool, card: StatusCard, area: Rect) {
    let mut lines = vec![Line::from("")];
    lines.extend(card.status);
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        card.description,
        Style::default().fg(C_DIM),
    )));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        card.hint,
        Style::default().fg(if focused { C_FOCUS } else { C_DIM }),
    )));

    f.render_widget(
        Paragraph::new(lines)
            .block(card_block(card.title, focused))
            .wrap(Wrap { trim: true }),
        area,
    );
}

/// Card for an enum control cycled with Enter: one row per variant, the current
/// one marked with ▶. `options` pairs each label with whether it is selected.
fn draw_enum_card(
    f: &mut UiFrame,
    app: &App,
    focus: Focus,
    title: &str,
    options: &[(String, bool)],
    area: Rect,
) {
    let focused = app.focus == focus;
    let block = card_block(title, focused);
    // Each option's row is a click target, as a strip's pills are; the rows
    // start below the blank first line.
    let inner = block.inner(area);
    let active = options.iter().position(|(_, selected)| *selected);
    for index in 0..options.len() {
        f.pill(
            text_row(inner, 1 + index as u16),
            focus,
            presses_to(index, active, options.len()),
        );
    }
    let mut lines = vec![Line::from("")];
    lines.extend(options.iter().map(|(label, selected)| {
        Line::from(vec![
            Span::styled(
                if *selected { "▶ " } else { "  " },
                Style::default().fg(if focused { C_FOCUS } else { C_TEXT }),
            ),
            Span::styled(
                label.as_str(),
                if *selected {
                    Style::default()
                        .fg(if focused { C_FOCUS } else { C_TEXT })
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(C_DIM)
                },
            ),
        ])
    }));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "[Enter] cycle",
        Style::default().fg(if focused { C_FOCUS } else { C_DIM }),
    )));

    f.render_widget(Paragraph::new(lines).block(block), area);
}

/// Label/selected pairs for a set of enum variants, in display order.
fn enum_options<T: PartialEq + ToString>(variants: &[T], current: T) -> Vec<(String, bool)> {
    variants
        .iter()
        .map(|variant| (variant.to_string(), *variant == current))
        .collect()
}

// ── The individual cards, shared by every model that has the control ──────────

fn draw_denoiser_card(f: &mut UiFrame, app: &App, area: Rect) {
    f.control(area, Focus::Denoiser);
    let ds = &app.device_state;
    let focused = app.focus == Focus::Denoiser;
    let description = "Reduces background noise in real time.";
    if !app.device_model.has_denoiser_level() {
        draw_toggle_card(
            f,
            focused,
            "Denoiser",
            "Status: ",
            ds.denoiser_enabled,
            description,
            area,
        );
        return;
    }

    // MV6 Gen 2: ←/→ sets the level. It reads as a value like Status, dimmed
    // while the Denoiser is off (the mic keeps it for when it is back on).
    // The 10-cell bar fits the narrowest card (80 columns).
    let level = ds.denoiser_level.min(100);
    let filled = usize::from(level.div_ceil(10));
    let (value_style, bar_style) = if ds.denoiser_enabled {
        (
            Style::default().fg(C_TEXT).add_modifier(Modifier::BOLD),
            Style::default().fg(C_ACCENT),
        )
    } else {
        (Style::default().fg(C_DIM), Style::default().fg(C_DISABLED))
    };
    let status = vec![
        toggle_status_line("Status: ", ds.denoiser_enabled),
        Line::from(vec![
            Span::styled("Level:  ", Style::default().fg(C_DIM)),
            Span::styled(format!("{level}%"), value_style),
            // Shown next to the value, like the Tone slider's hint, so it
            // fits the narrowest card.
            Span::styled(
                if focused { " ◄ ►" } else { "" },
                Style::default().fg(C_FOCUS),
            ),
        ]),
        Line::from(vec![
            Span::styled("█".repeat(filled), bar_style),
            Span::styled("░".repeat(10 - filled), Style::default().fg(C_DISABLED)),
        ]),
    ];
    let card = StatusCard {
        title: "Denoiser",
        status,
        description,
        hint: "[Enter] toggle",
    };
    draw_status_card(f, focused, card, area);
}

fn draw_popper_stopper_card(f: &mut UiFrame, app: &App, area: Rect) {
    f.control(area, Focus::PopperStopper);
    draw_toggle_card(
        f,
        app.focus == Focus::PopperStopper,
        "Popper Stopper",
        "Status: ",
        app.device_state.popper_stopper_enabled,
        "Reduces plosive sounds (p, b, t).",
        area,
    );
}

/// Says what pressing the physical button does, never ON/OFF or Enabled:
/// "Mute Button: ON" reads as the mic being muted.
fn draw_mute_btn_card(f: &mut UiFrame, app: &App, area: Rect) {
    f.control(area, Focus::MuteBtnDisable);
    let read = app.device_state.mute_btn_disabled.is_some();
    let needs_firmware = app
        .device_state
        .mute_button_needs_firmware(app.device_model)
        .map(|firmware| format!("Needs firmware {firmware}+."));
    let card = StatusCard {
        title: "Mute Button",
        status: vec![Line::from(match &needs_firmware {
            Some(_) => vec![
                Span::styled("Firmware: ", Style::default().fg(C_DIM)),
                Span::styled(
                    &app.device_state.firmware_version,
                    Style::default().fg(C_TEXT),
                ),
            ],
            None => vec![
                Span::styled("Pressing it: ", Style::default().fg(C_DIM)),
                mute_btn_span(app.device_state.mute_btn_disabled),
            ],
        })],
        description: if read {
            "Whether pressing the mic's mute button mutes it."
        } else if let Some(needs_firmware) = &needs_firmware {
            needs_firmware
        } else {
            "Unavailable: its state could not be read."
        },
        hint: if read {
            "[Enter] toggle"
        } else {
            "🔒 Unavailable"
        },
    };
    draw_status_card(f, app.focus == Focus::MuteBtnDisable, card, area);
}

/// The physical mute button's state for the card and the Summary.
fn mute_btn_span(disabled: Option<bool>) -> Span<'static> {
    match disabled {
        None => Span::styled("Unknown", Style::default().fg(C_WARN)),
        Some(true) => Span::styled("Ignored", Style::default().fg(C_WARN)),
        Some(false) => Span::styled("Works", Style::default().fg(C_TEXT)),
    }
}

fn draw_limiter_card(f: &mut UiFrame, app: &App, area: Rect) {
    f.control(area, Focus::Limiter);
    let focused = app.focus == Focus::Limiter;
    let title = "Limiter";
    let status_label = "Status: ";
    let Some(enabled) = app.device_state.limiter_enabled else {
        // Only the MV7's optional read leaves it unread.
        let card = StatusCard {
            title,
            status: vec![Line::from(vec![
                Span::styled(status_label, Style::default().fg(C_DIM)),
                Span::styled("Unknown", Style::default().fg(C_WARN)),
            ])],
            description: "Unavailable: its state could not be read.",
            hint: "🔒 Unavailable",
        };
        draw_status_card(f, focused, card, area);
        return;
    };
    draw_toggle_card(
        f,
        focused,
        title,
        status_label,
        enabled,
        "Prevents clipping by capping loud peaks.",
        area,
    );
}

fn draw_compressor_card(f: &mut UiFrame, app: &App, area: Rect) {
    f.control(area, Focus::Compressor);
    let options = enum_options(
        &[
            CompressorPreset::Off,
            CompressorPreset::Light,
            CompressorPreset::Medium,
            CompressorPreset::Heavy,
        ],
        app.device_state.compressor,
    );
    draw_enum_card(f, app, Focus::Compressor, "Compressor", &options, area);
}

fn draw_hpf_card(f: &mut UiFrame, app: &App, area: Rect) {
    f.control(area, Focus::Hpf);
    let options = enum_options(
        &[HpfFrequency::Off, HpfFrequency::Hz75, HpfFrequency::Hz150],
        app.device_state.hpf,
    );
    draw_enum_card(f, app, Focus::Hpf, "High-Pass Filter", &options, area);
}

// ─────────────────────────────────────────────────────────────────────────────
// MVX2U Gen 2 EQ Tab — same visual style as Gen 1, no master enable, no per-band enable
// ─────────────────────────────────────────────────────────────────────────────
fn draw_gen2_eq_tab(f: &mut UiFrame, app: &App, area: Rect) {
    // Gen 2: Auto mode shows the Tone slider; Manual mode shows the 5-band EQ.
    if app.device_state.mode == InputMode::Auto {
        draw_mv6_eq_tab(f, app, area);
        return;
    }
    draw_eq_bands(f, app, area.inner(Margin::new(1, 1)));
}

/// The "Selected Band: Band N (freq)" header text shared by both EQ layouts.
fn selected_band_spans(app: &App, focused: bool) -> Vec<Span<'static>> {
    let freq_label = format_band_freq(app.eq_selected_band);
    vec![
        Span::styled(
            "Selected Band:  ",
            Style::default().fg(if focused { C_FOCUS } else { C_DIM }),
        ),
        Span::styled(
            format!("Band {} ", app.eq_selected_band + 1),
            Style::default()
                .fg(if focused { C_FOCUS } else { C_TEXT })
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!("({freq_label})"), Style::default().fg(C_DIM)),
        Span::styled(
            if focused {
                "  ◄ ► to change band"
            } else {
                ""
            },
            Style::default().fg(C_DIM),
        ),
    ]
}

fn format_band_freq(band: usize) -> String {
    let freq = EQ_BAND_FREQS[band];
    if freq >= 1000 {
        format!("{}k Hz", freq / 1000)
    } else {
        format!("{freq} Hz")
    }
}

/// Rows above an EQ band's text: the gain bar (8) and a blank row.
const EQ_BAR_ROWS: u16 = 9;

/// The widest text in an EQ band column: "Gain: +0.0 dB".
const EQ_BAND_TEXT_WIDTH: u16 = 13;

/// One EQ band column `width` cells wide: gain bar, frequency, the On row when
/// `enabled` is given (the MVX2U Gen 1, at row `EQ_BAR_ROWS + 1`), and gain.
fn eq_band_column(
    app: &App,
    band: usize,
    enabled: Option<bool>,
    focused: bool,
    width: u16,
) -> Paragraph<'static> {
    let eq = &app.device_state.eq_bands[band];
    let gain_foc = app.focus == Focus::EqGain(band);
    // Boosts and cuts share the accent; a flat band stays dim.
    let gain_color = if eq.gain_db == 0 { C_DIM } else { C_ACCENT };

    // Vertical gain bar: −8.0 dB = bottom (row 0), +6.0 dB = top (row 7).
    // gain_db is in tenths, so the 14 dB span is −80..+60.
    let bar_height = EQ_BAR_ROWS as i32 - 2;
    let bar_row = |gain_tenths: i32| ((gain_tenths + 80) * bar_height / 140).clamp(0, bar_height);
    let bar_pos = bar_row(i32::from(eq.gain_db));
    let mut lines: Vec<Line> = (0..=bar_height)
        .rev()
        .map(|row| {
            Line::from(if row == bar_pos {
                Span::styled("━━━━", Style::default().fg(gain_color))
            } else if row == bar_row(0) {
                Span::styled("────", Style::default().fg(C_BORDER))
            } else {
                Span::styled("    ", Style::default())
            })
        })
        .collect();
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled("Freq: ", Style::default().fg(C_DIM)),
        Span::styled(format_band_freq(band), Style::default().fg(C_TEXT)),
    ]));
    if let Some(enabled) = enabled {
        let en_foc = app.focus == Focus::EqBandEnable(band);
        lines.push(Line::from(vec![
            Span::styled(
                "On:   ",
                Style::default().fg(if en_foc { C_FOCUS } else { C_DIM }),
            ),
            bool_span(enabled),
        ]));
    }
    lines.push(Line::from(vec![
        Span::styled(
            "Gain: ",
            Style::default().fg(if gain_foc { C_FOCUS } else { C_DIM }),
        ),
        Span::styled(
            eq_gain_text(eq.gain_db),
            if gain_foc {
                Style::default().fg(C_FOCUS).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(gain_color)
            },
        ),
    ]));
    Paragraph::new(lines)
        .block(eq_band_block(
            band,
            band == app.eq_selected_band,
            focused,
            width,
        ))
        .style(Style::default().bg(C_BG))
}

/// One EQ band column's frame; the selected band gets a thick border. The text
/// keeps a cell off each side unless that would cut it, as at 80 columns.
fn eq_band_block(band: usize, selected: bool, focused: bool, width: u16) -> Block<'static> {
    let padding = if width >= EQ_BAND_TEXT_WIDTH + 4 {
        Padding::horizontal(1)
    } else {
        Padding::ZERO
    };
    let border_color = if focused {
        C_FOCUS
    } else if selected {
        C_TEXT
    } else {
        C_BORDER
    };
    Block::default()
        .title(Span::styled(
            format!(" Band {} ", band + 1),
            if selected {
                Style::default().fg(C_TEXT).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(C_DIM)
            },
        ))
        .borders(Borders::ALL)
        .border_type(if selected {
            BorderType::Thick
        } else {
            BorderType::Rounded
        })
        .border_style(Style::default().fg(border_color))
        .padding(padding)
}

/// The 5-band EQ editor (band selector + one column per band) without master or
/// per-band enables. Shared by the MVX2U Gen 2 and the MV6 Gen 2 (Advanced).
fn draw_eq_bands(f: &mut UiFrame, app: &App, area: Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // band selector header
            Constraint::Min(0),    // band columns
        ])
        .split(area);

    f.control(chunks[0], Focus::EqBandSelect);

    // ── Header: band selector only (no master enable) ─────────────────────────
    let band_sel_focused = app.focus == Focus::EqBandSelect;
    let header = Paragraph::new(Line::from(selected_band_spans(app, band_sel_focused)))
        .block(focus_border(band_sel_focused));
    f.render_widget(header, chunks[0]);

    // ── Band columns ──────────────────────────────────────────────────────────
    let band_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints(vec![Constraint::Percentage(20); 5])
        .split(chunks[1]);

    for (i, band_area) in band_cols.iter().enumerate() {
        f.control(*band_area, Focus::EqGain(i));
        let focused = app.focus == Focus::EqGain(i);
        f.render_widget(
            eq_band_column(app, i, None, focused, band_area.width),
            *band_area,
        );
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Tab locked / not-available notices
// ─────────────────────────────────────────────────────────────────────────────

/// Shown on EQ/Dynamics when an MVX2U Gen 1 or MV7 is in Auto Level mode.
fn draw_tab_locked_notice(f: &mut UiFrame, area: Rect, tab_name: &str) {
    let lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            "🔒  Auto Level mode is active",
            Style::default().fg(C_WARN).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(Span::styled(
            format!("{tab_name} is managed by the device and cannot be configured independently."),
            Style::default().fg(C_DIM),
        )),
        Line::from(""),
        Line::from(Span::styled(
            "Switch to Manual mode on the Main tab to access this section.",
            Style::default().fg(C_DIM),
        )),
    ];
    render_notice(f, area, lines);
}

/// The first readback failed, so every setting but mute would show a
/// default that was never the mic's. Mute shows only when it could be sent:
/// not while another shurectl holds the device, when nothing can be, and
/// the live poll reads everything once it is free.
fn draw_never_read(f: &mut UiFrame, app: &App, area: Rect) {
    let dim = |text: &'static str| Line::from(Span::styled(text, Style::default().fg(C_DIM)));
    let heading = |text: &'static str| {
        Line::from(Span::styled(
            text,
            Style::default().fg(C_WARN).add_modifier(Modifier::BOLD),
        ))
    };
    // Nothing could be sent (`App::shows_no_controls()`): no Mute either.
    if app.shows_no_controls() {
        let notice = Layout::vertical([Constraint::Min(0)])
            .horizontal_margin(1)
            .split(area)[0];
        let lines = if app.is_waiting_for_device() {
            vec![
                Line::from(""),
                heading("Another shurectl is using the device"),
                Line::from(""),
                dim("Your settings show here as soon as it is done."),
            ]
        } else {
            vec![
                Line::from(""),
                heading("The device isn't connected"),
                Line::from(""),
                dim("Nothing can be sent to it, Mute included."),
                dim("Your settings show here once shurectl reconnects."),
            ]
        };
        render_notice(f, notice, lines);
        return;
    }
    let [mute_row, notice] = Layout::vertical([Constraint::Length(3), Constraint::Min(0)])
        .horizontal_margin(1)
        .areas(area);
    // Wide enough for its hint at 80 columns.
    let [mute, _] =
        Layout::horizontal([Constraint::Length(34), Constraint::Fill(1)]).areas(mute_row);
    draw_mute_block(f, app, mute);
    let mut lines = vec![
        Line::from(""),
        heading("Settings not read from the device yet"),
        Line::from(""),
        dim("The other settings show once shurectl has read them."),
        dim("Mute doesn't need them."),
        Line::from(""),
        dim("Press r to read the device again."),
    ];
    // shurectl supports only the latest firmware, and the Info tab that shows
    // the version is locked here. Not when nothing answered, as the CLI
    // doesn't advise it then either.
    if app.never_read_answered {
        lines.push(dim(
            "If that doesn't help, update its firmware in the MOTIV app.",
        ));
    }
    if let Some(version) = &app.never_read_firmware {
        lines.push(Line::from(""));
        lines.push(Line::from(vec![
            Span::styled("Firmware: ", Style::default().fg(C_DIM)),
            Span::styled(version.as_str(), Style::default().fg(C_TEXT)),
        ]));
    }
    render_notice(f, notice, lines);
}

fn render_notice(f: &mut UiFrame, area: Rect, lines: Vec<Line>) {
    let p = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(C_DISABLED))
                .padding(Padding::horizontal(2)),
        )
        .alignment(Alignment::Left)
        .style(Style::default().bg(C_BG));
    f.render_widget(p, area);
}

// ─────────────────────────────────────────────────────────────────────────────
// EQ Tab
// ─────────────────────────────────────────────────────────────────────────────
fn draw_eq_tab(f: &mut UiFrame, app: &App, area: Rect) {
    match app.device_model {
        DeviceModel::Mv6Gen2 => draw_mv6_gen2_eq_tab(f, app, area),
        DeviceModel::Mv6 | DeviceModel::Mv7Plus => draw_mv6_eq_tab(f, app, area),
        DeviceModel::Mvx2uGen2 => draw_gen2_eq_tab(f, app, area),
        // EQ is locked in Auto on these two (`is_tab_locked()`).
        DeviceModel::Mvx2u | DeviceModel::Mv7 if app.device_state.mode == InputMode::Auto => {
            draw_tab_locked_notice(f, area, "EQ");
        }
        DeviceModel::Mv7 => draw_mv7_eq_tab(f, app, area),
        DeviceModel::Mvx2u => draw_gen1_eq_tab(f, app, area),
    }
}

/// The MVX2U Gen 1 EQ: master enable, band selector, and five bands with
/// their own on/off switches.
fn draw_gen1_eq_tab(f: &mut UiFrame, app: &App, area: Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // master enable + band selector
            Constraint::Min(0),    // band columns
        ])
        .horizontal_margin(1)
        .split(area);

    f.control(chunks[0], Focus::EqBandSelect);
    let header_inner = chunks[0].inner(Margin::new(1, 1));
    // "EQ:  " followed by the five-cell ON/OFF span.
    f.control(
        Rect::new(header_inner.x, header_inner.y, 10, 1).intersection(header_inner),
        Focus::EqEnable,
    );

    // ── EQ master enable header ───────────────────────────────────────────────
    let eq_en_focused = app.focus == Focus::EqEnable;
    let band_sel_focused = app.focus == Focus::EqBandSelect;
    let mut spans = vec![
        Span::styled(
            "EQ:  ",
            Style::default().fg(if eq_en_focused { C_FOCUS } else { C_DIM }),
        ),
        bool_span(app.device_state.eq_enabled),
        Span::styled("   ", Style::default()),
    ];
    spans.extend(selected_band_spans(app, band_sel_focused));
    let header = Paragraph::new(with_hint(
        spans,
        eq_en_focused,
        "  [Enter] toggle",
        header_inner.width,
    ))
    .block(focus_border(eq_en_focused || band_sel_focused));
    f.render_widget(header, chunks[0]);

    // ── Band columns ──────────────────────────────────────────────────────────
    let band_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints(vec![Constraint::Percentage(20); 5])
        .split(chunks[1]);

    for (i, (band, band_area)) in app
        .device_state
        .eq_bands
        .iter()
        .zip(band_cols.iter())
        .enumerate()
    {
        f.control(*band_area, Focus::EqGain(i));
        // The enable row sits below the bar and the frequency.
        let band_inner = band_area.inner(Margin::new(1, 1));
        f.control(
            text_row(band_inner, EQ_BAR_ROWS + 1),
            Focus::EqBandEnable(i),
        );
        let focused = app.focus == Focus::EqBandEnable(i) || app.focus == Focus::EqGain(i);
        f.render_widget(
            eq_band_column(app, i, Some(band.enabled), focused, band_area.width),
            *band_area,
        );
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Reverb Tab (MV7+ only)
// ─────────────────────────────────────────────────────────────────────────────
fn draw_reverb_tab(f: &mut UiFrame, app: &App, area: Rect) {
    let ds = &app.device_state;

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(0), Constraint::Length(3)])
        .horizontal_margin(1)
        .split(area);

    let rev_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints(vec![Constraint::Ratio(1, 3); 3])
        .split(rows[0]);

    f.control(rev_cols[0], Focus::ReverbOutput);
    f.control(rev_cols[1], Focus::ReverbMonitor);
    f.control(rev_cols[2], Focus::ReverbPreset);
    f.control(rows[1], Focus::ReverbIntensity);

    draw_toggle_card(
        f,
        app.focus == Focus::ReverbOutput,
        "Reverb Output",
        "On output: ",
        ds.reverb_on_output,
        "Applies reverb to speaker/headphones.",
        rev_cols[0],
    );

    draw_toggle_card(
        f,
        app.focus == Focus::ReverbMonitor,
        "Reverb Monitor",
        "Monitoring: ",
        ds.reverb_monitoring,
        "Applies reverb to direct monitor mix.",
        rev_cols[1],
    );

    let reverb_types = enum_options(
        &[ReverbType::Plate, ReverbType::Hall, ReverbType::Studio],
        ds.reverb_type,
    );
    draw_enum_card(
        f,
        app,
        Focus::ReverbPreset,
        "Reverb Type",
        &reverb_types,
        rev_cols[2],
    );

    // Reverb Intensity — full-width bar across the bottom
    let rint_foc = app.focus == Focus::ReverbIntensity;
    let intensity = ds.reverb_intensity;
    let rint_gauge = slider_gauge(
        "Reverb Intensity",
        &format!("{intensity}%"),
        rint_foc,
        C_BLUE,
        rows[1].width,
    )
    .ratio(intensity as f64 / 100.0)
    .label(format!("Dry ◄─{:3}%─► Wet", intensity));
    f.render_widget(rint_gauge, rows[1]);
}

// ─────────────────────────────────────────────────────────────────────────────
// LED Tab (MV7 and MV7+)
// ─────────────────────────────────────────────────────────────────────────────

fn draw_led_color_gauge(
    f: &mut UiFrame,
    app: &App,
    focus: Focus,
    value: u8,
    label: &str,
    color: Color,
    area: Rect,
) {
    f.control(area, focus);
    let focused = app.focus == focus;
    let gauge = slider_gauge(label, &value.to_string(), focused, color, area.width)
        .ratio(value as f64 / 255.0)
        .label(format!("0 ◄─{:3}─► 255", value));
    f.render_widget(gauge, area);
}

fn draw_led_row(
    f: &mut UiFrame,
    app: &App,
    focus: Focus,
    label: &str,
    value: Span<'_>,
    hint: &str,
    area: Rect,
) {
    f.control(area, focus);
    let focused = app.focus == focus;
    let block = card_block(label, focused);
    let line = with_hint(
        vec![
            Span::styled(format!("{label}:  "), Style::default().fg(C_DIM)),
            value,
        ],
        focused,
        hint,
        block.inner(area).width,
    );
    f.render_widget(Paragraph::new(line).block(block), area);
}

fn draw_led_cycle_row(
    f: &mut UiFrame,
    app: &App,
    focus: Focus,
    label: &str,
    value: &str,
    area: Rect,
) {
    let value_span = Span::styled(
        format!("[ {value} ]"),
        Style::default().fg(C_TEXT).add_modifier(Modifier::BOLD),
    );
    draw_led_row(f, app, focus, label, value_span, "  [Enter] cycle", area);
}

fn draw_led_toggle_row(
    f: &mut UiFrame,
    app: &App,
    focus: Focus,
    label: &str,
    enabled: bool,
    area: Rect,
) {
    draw_led_row(
        f,
        app,
        focus,
        label,
        bool_span(enabled),
        "  [Enter] toggle",
        area,
    );
}

/// The MV7+ can't report its pulsing theme, so it is unknown until chosen here.
fn pulsing_theme_text(theme: Option<LedPulsingTheme>) -> String {
    theme.map_or_else(|| "Unknown".to_string(), |theme| theme.to_string())
}

fn draw_led_tab(f: &mut UiFrame, app: &App, area: Rect) {
    match app.device_model {
        DeviceModel::Mv7 => draw_mv7_led_tab(f, app, area),
        DeviceModel::Mv7Plus => draw_mv7plus_led_tab(f, app, area),
        // These models have no LED settings, so the tab is hidden (`is_tab_hidden()`).
        DeviceModel::Mvx2u | DeviceModel::Mvx2uGen2 | DeviceModel::Mv6 | DeviceModel::Mv6Gen2 => {}
    }
}

fn draw_mv7plus_led_tab(f: &mut UiFrame, app: &App, area: Rect) {
    let ds = &app.device_state;

    let custom_color_zones: usize = match ds.led_behavior {
        LedBehavior::Solid if ds.led_solid_theme == LedSolidTheme::Custom => 1,
        LedBehavior::Pulsing if ds.led_pulsing_theme == Some(LedPulsingTheme::Custom) => 1,
        LedBehavior::Live if ds.led_live_theme == LedLiveTheme::Custom => 3,
        _ => 0,
    };

    // 3 control rows + one 3-line row per color zone
    let color_rows_height = custom_color_zones as u16 * 3;
    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),                 // Behavior
            Constraint::Length(3),                 // Brightness
            Constraint::Length(3),                 // Theme
            Constraint::Length(color_rows_height), // color zones (0 if not Custom)
            Constraint::Min(0),                    // padding
        ])
        .horizontal_margin(1)
        .split(area);

    // Behavior row
    draw_led_cycle_row(
        f,
        app,
        Focus::LedBehavior,
        "Behavior",
        &ds.led_behavior.to_string(),
        sections[0],
    );

    // Brightness row
    draw_led_cycle_row(
        f,
        app,
        Focus::LedBrightness,
        "Brightness",
        &ds.led_brightness.to_string(),
        sections[1],
    );

    // Theme row (label and options are context-sensitive)
    let theme_str = match ds.led_behavior {
        LedBehavior::Live => ds.led_live_theme.to_string(),
        LedBehavior::Solid => ds.led_solid_theme.to_string(),
        LedBehavior::Pulsing => pulsing_theme_text(ds.led_pulsing_theme),
    };
    draw_led_cycle_row(f, app, Focus::LedTheme, "Theme", &theme_str, sections[2]);

    // Color zone rows — only rendered when Custom theme is active
    if custom_color_zones == 0 {
        return;
    }

    let zone_areas = Layout::default()
        .direction(Direction::Vertical)
        .constraints(vec![Constraint::Length(3); custom_color_zones])
        .split(sections[3]);

    match ds.led_behavior {
        LedBehavior::Solid => {
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints(vec![Constraint::Ratio(1, 3); 3])
                .split(zone_areas[0]);
            draw_led_color_gauge(
                f,
                app,
                Focus::LedSolidR,
                ds.led_solid_rgb[0],
                "Solid R",
                Color::Rgb(240, 90, 90),
                cols[0],
            );
            draw_led_color_gauge(
                f,
                app,
                Focus::LedSolidG,
                ds.led_solid_rgb[1],
                "Solid G",
                Color::Rgb(60, 200, 60),
                cols[1],
            );
            draw_led_color_gauge(
                f,
                app,
                Focus::LedSolidB,
                ds.led_solid_rgb[2],
                "Solid B",
                Color::Rgb(90, 140, 240),
                cols[2],
            );
        }
        LedBehavior::Pulsing => {
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints(vec![Constraint::Ratio(1, 3); 3])
                .split(zone_areas[0]);
            draw_led_color_gauge(
                f,
                app,
                Focus::LedPulsingR,
                ds.led_pulsing_rgb[0],
                "Pulsing R",
                Color::Rgb(240, 90, 90),
                cols[0],
            );
            draw_led_color_gauge(
                f,
                app,
                Focus::LedPulsingG,
                ds.led_pulsing_rgb[1],
                "Pulsing G",
                Color::Rgb(60, 200, 60),
                cols[1],
            );
            draw_led_color_gauge(
                f,
                app,
                Focus::LedPulsingB,
                ds.led_pulsing_rgb[2],
                "Pulsing B",
                Color::Rgb(90, 140, 240),
                cols[2],
            );
        }
        LedBehavior::Live => {
            // zone_areas[0] = edge, [1] = middle, [2] = interior
            let edge_cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints(vec![Constraint::Ratio(1, 3); 3])
                .split(zone_areas[0]);
            draw_led_color_gauge(
                f,
                app,
                Focus::LedLiveEdgeR,
                ds.led_live_edge_rgb[0],
                "Edge R",
                Color::Rgb(240, 90, 90),
                edge_cols[0],
            );
            draw_led_color_gauge(
                f,
                app,
                Focus::LedLiveEdgeG,
                ds.led_live_edge_rgb[1],
                "Edge G",
                Color::Rgb(60, 200, 60),
                edge_cols[1],
            );
            draw_led_color_gauge(
                f,
                app,
                Focus::LedLiveEdgeB,
                ds.led_live_edge_rgb[2],
                "Edge B",
                Color::Rgb(90, 140, 240),
                edge_cols[2],
            );

            let mid_cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints(vec![Constraint::Ratio(1, 3); 3])
                .split(zone_areas[1]);
            draw_led_color_gauge(
                f,
                app,
                Focus::LedLiveMiddleR,
                ds.led_live_middle_rgb[0],
                "Middle R",
                Color::Rgb(240, 90, 90),
                mid_cols[0],
            );
            draw_led_color_gauge(
                f,
                app,
                Focus::LedLiveMiddleG,
                ds.led_live_middle_rgb[1],
                "Middle G",
                Color::Rgb(60, 200, 60),
                mid_cols[1],
            );
            draw_led_color_gauge(
                f,
                app,
                Focus::LedLiveMiddleB,
                ds.led_live_middle_rgb[2],
                "Middle B",
                Color::Rgb(90, 140, 240),
                mid_cols[2],
            );

            let int_cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints(vec![Constraint::Ratio(1, 3); 3])
                .split(zone_areas[2]);
            draw_led_color_gauge(
                f,
                app,
                Focus::LedLiveInteriorR,
                ds.led_live_interior_rgb[0],
                "Interior R",
                Color::Rgb(240, 90, 90),
                int_cols[0],
            );
            draw_led_color_gauge(
                f,
                app,
                Focus::LedLiveInteriorG,
                ds.led_live_interior_rgb[1],
                "Interior G",
                Color::Rgb(60, 200, 60),
                int_cols[1],
            );
            draw_led_color_gauge(
                f,
                app,
                Focus::LedLiveInteriorB,
                ds.led_live_interior_rgb[2],
                "Interior B",
                Color::Rgb(90, 140, 240),
                int_cols[2],
            );
        }
    }
}

/// MV7 LED panel: two boolean switches in the same row layout as the MV7+ LED tab.
fn draw_mv7_led_tab(f: &mut UiFrame, app: &App, area: Rect) {
    let ds = &app.device_state;
    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // Live Meter
            Constraint::Length(3), // Night Mode
            Constraint::Min(0),    // padding
        ])
        .horizontal_margin(1)
        .split(area);

    draw_led_toggle_row(
        f,
        app,
        Focus::LedLiveMeter,
        "Live Meter",
        ds.led_live_meter,
        sections[0],
    );
    draw_led_toggle_row(
        f,
        app,
        Focus::LedNightMode,
        "Night Mode",
        ds.led_night_mode,
        sections[1],
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// Dynamics Tab
// ─────────────────────────────────────────────────────────────────────────────
fn draw_dynamics_tab(f: &mut UiFrame, app: &App, area: Rect) {
    if app.is_tab_locked(Tab::Dynamics) {
        draw_tab_locked_notice(f, area, "Dynamics");
        return;
    }
    let manual = app.device_state.mode == InputMode::Manual;
    let cards: &[CardFn] = match app.device_model {
        DeviceModel::Mvx2u => &[draw_limiter_card, draw_compressor_card, draw_hpf_card],
        // The MV7 has no HPF.
        DeviceModel::Mv7 => &[draw_limiter_card, draw_compressor_card],
        // Gen 2 Auto mode has no Limiter or Compressor.
        DeviceModel::Mvx2uGen2 if !manual => {
            &[draw_denoiser_card, draw_popper_stopper_card, draw_hpf_card]
        }
        DeviceModel::Mvx2uGen2 => &[
            draw_limiter_card,
            draw_compressor_card,
            draw_denoiser_card,
            draw_popper_stopper_card,
            draw_hpf_card,
        ],
        DeviceModel::Mv6 | DeviceModel::Mv6Gen2 => &[
            draw_denoiser_card,
            draw_popper_stopper_card,
            draw_mute_btn_card,
            draw_hpf_card,
        ],
        DeviceModel::Mv7Plus => &[
            draw_limiter_card,
            draw_compressor_card,
            draw_denoiser_card,
            draw_popper_stopper_card,
            draw_mute_btn_card,
            draw_hpf_card,
        ],
    };
    draw_card_grid(f, app, area, cards);
}

// ─────────────────────────────────────────────────────────────────────────────
// MV7 EQ Tab — one four-way preset (High Pass and Presence Boost switches)
// ─────────────────────────────────────────────────────────────────────────────
fn draw_mv7_eq_tab(f: &mut UiFrame, app: &App, area: Rect) {
    let options = enum_options(
        &[
            EqPreset::Flat,
            EqPreset::HighPass,
            EqPreset::PresenceBoost,
            EqPreset::HighPassPresenceBoost,
        ],
        app.device_state.eq_preset,
    );
    // "▶ High Pass + Presence Boost" (28 cells) plus the card's border and
    // horizontal padding (4 cells) needs 32 cells; keep a third of the width
    // when the terminal is wide enough, like the Dynamics cards.
    let [card, _] = Layout::horizontal([Constraint::Min(34), Constraint::Ratio(2, 3)])
        .horizontal_margin(1)
        .areas(area);
    f.control(card, Focus::EqPreset);
    draw_enum_card(f, app, Focus::EqPreset, "EQ", &options, card);
}

// ─────────────────────────────────────────────────────────────────────────────
// Presets Tab
// ─────────────────────────────────────────────────────────────────────────────
fn draw_presets_tab(f: &mut UiFrame, app: &App, area: Rect) {
    // Each slot gets a fixed-height card: name row (3) + actions row (2) = 5 lines,
    // so all four fit an 80x24 terminal.
    let slot_constraints: Vec<Constraint> = (0..4).map(|_| Constraint::Length(5)).collect();
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints(slot_constraints)
        .horizontal_margin(1)
        .split(area);

    for i in 0..4 {
        draw_preset_card(f, app, i, rows[i]);
    }
}

fn draw_preset_card(f: &mut UiFrame, app: &App, index: usize, area: Rect) {
    // Split the card into name row and actions row.
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Length(2)])
        .split(area);

    draw_preset_name_row(f, app, index, rows[0]);
    draw_preset_actions_row(f, app, index, rows[1]);
}

/// `text`, ending in "…" when it is wider than `width` cells.
fn cut_to(text: &str, width: u16) -> String {
    let width = usize::from(width);
    if Span::raw(text).width() <= width {
        return text.to_string();
    }
    let mut cut = String::new();
    let mut used = 0;
    for c in text.chars() {
        used += Span::raw(c.to_string()).width();
        if used >= width {
            break;
        }
        cut.push(c);
    }
    format!("{}…", cut.trim_end())
}

fn draw_preset_name_row(f: &mut UiFrame, app: &App, index: usize, area: Rect) {
    f.control(area, Focus::PresetName(index));
    // Inside the border and its padding.
    let inner_width = area.width.saturating_sub(4);
    let focused = app.focus == Focus::PresetName(index);
    let editing = app.editing_preset_name && app.editing_preset_index == index;

    let (name_text, border_color, title_style) = match &app.presets[index] {
        Some(slot) => {
            let display = if editing {
                format!("{}_", app.name_draft) // show cursor
            } else {
                slot.name.clone()
            };
            let color = if editing {
                C_ACCENT
            } else if focused {
                C_FOCUS
            } else {
                C_BORDER
            };
            let style = if focused || editing {
                Style::default().fg(C_FOCUS).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(C_TEXT)
            };
            (display, color, style)
        }
        None => {
            let color = if focused { C_FOCUS } else { C_DISABLED };
            let style = if focused {
                Style::default().fg(C_FOCUS).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(C_DIM)
            };
            let name = match &app.preset_problems[index] {
                Some(PresetProblem::File(_)) => "Unreadable file",
                Some(PresetProblem::Folder(_)) => "Not available",
                None => "Empty",
            };
            (String::from(name), color, style)
        }
    };

    let summary_line = match (&app.presets[index], &app.preset_problems[index]) {
        (Some(slot), _) if !editing => Line::from(Span::styled(
            cut_to(&slot.summary(app.device_model), inner_width),
            Style::default().fg(C_DIM),
        )),
        (None, Some(problem)) => {
            let text = match problem {
                PresetProblem::File(cause) => {
                    format!("preset_{}.toml couldn't be read: {cause}", index + 1)
                }
                PresetProblem::Folder(cause) => {
                    format!("The preset folder can't be used: {cause}")
                }
            };
            Line::from(Span::styled(
                cut_to(&text, inner_width),
                Style::default().fg(C_WARN),
            ))
        }
        (Some(_) | None, _) => Line::from(""),
    };

    let border = Block::default()
        .title(Span::styled(
            format!("  Preset {}  ", index + 1),
            title_style,
        ))
        .borders(Borders::TOP | Borders::LEFT | Borders::RIGHT)
        .border_type(if focused || editing {
            BorderType::Thick
        } else {
            BorderType::Rounded
        })
        .border_style(Style::default().fg(border_color))
        .padding(Padding::horizontal(1));

    let content = vec![
        with_name_hint(
            vec![Span::styled(
                format!("  {name_text}"),
                if editing {
                    Style::default().fg(C_ACCENT).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(C_TEXT)
                },
            )],
            editing,
            focused && app.presets[index].is_some(),
            border.inner(area).width,
        ),
        summary_line,
    ];

    let block = Paragraph::new(content)
        .block(border)
        .style(Style::default().bg(C_BG));
    f.render_widget(block, area);
}

fn draw_preset_actions_row(f: &mut UiFrame, app: &App, index: usize, area: Rect) {
    let focused = app.focus == Focus::PresetActions(index);
    let filled = app.presets[index].is_some();
    let unreadable = app.preset_problems[index]
        .as_ref()
        .is_some_and(PresetProblem::is_file);

    let actions: Line = if unreadable {
        Line::from(vec![
            Span::styled(
                " [d] ",
                Style::default().fg(if focused { C_ERROR } else { C_DIM }),
            ),
            Span::styled(
                "Delete the file",
                Style::default().fg(if focused { C_TEXT } else { C_DIM }),
            ),
        ])
    } else if filled {
        Line::from(vec![
            Span::styled(
                " [Enter] ",
                Style::default()
                    .fg(if focused { C_ACCENT } else { C_DIM })
                    .add_modifier(if focused {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
            ),
            Span::styled(
                "Load  ",
                Style::default().fg(if focused { C_TEXT } else { C_DIM }),
            ),
            Span::styled(
                " [s] ",
                Style::default().fg(if focused { C_ACCENT } else { C_DIM }),
            ),
            Span::styled(
                "Save  ",
                Style::default().fg(if focused { C_TEXT } else { C_DIM }),
            ),
            Span::styled(
                " [d] ",
                Style::default().fg(if focused { C_ERROR } else { C_DIM }),
            ),
            Span::styled(
                "Delete",
                Style::default().fg(if focused { C_TEXT } else { C_DIM }),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled(
                " [s] ",
                Style::default().fg(if focused { C_ACCENT } else { C_DIM }),
            ),
            Span::styled(
                "Save current settings here",
                Style::default().fg(if focused { C_TEXT } else { C_DIM }),
            ),
        ])
    };

    let border_color = if focused { C_FOCUS } else { C_BORDER };

    let border = Block::default()
        .borders(Borders::BOTTOM | Borders::LEFT | Borders::RIGHT)
        .border_type(if focused {
            BorderType::Thick
        } else {
            BorderType::Rounded
        })
        .border_style(Style::default().fg(border_color))
        .padding(Padding::horizontal(1));
    let action_row = text_row(border.inner(area), 0);
    let keys: &[KeyCode] = if unreadable {
        &[KeyCode::Char('d')]
    } else if filled {
        &[KeyCode::Enter, KeyCode::Char('s'), KeyCode::Char('d')]
    } else {
        &[KeyCode::Char('s')]
    };
    let mut x = action_row.x;
    // Each action is a shortcut span plus a label span. Derive hit widths from
    // those same spans so Load, Save, and Delete can never share a target.
    for (spans, key) in actions.spans.as_chunks::<2>().0.iter().zip(keys) {
        let width = spans.iter().map(Span::width).sum::<usize>() as u16;
        f.hits.add(
            Rect::new(x, action_row.y, width, 1).intersection(action_row),
            Target::PresetAction(index, *key),
        );
        x = x.saturating_add(width);
    }

    let block = Paragraph::new(actions)
        .block(border)
        .style(Style::default().bg(C_BG));
    f.render_widget(block, area);
}

// ─────────────────────────────────────────────────────────────────────────────
// Info Tab
// ─────────────────────────────────────────────────────────────────────────────
fn draw_info_tab(f: &mut UiFrame, app: &App, area: Rect) {
    let ds = &app.device_state;
    let model = app.device_model;
    let border = focus_border(false).padding(Padding::horizontal(1));

    let (vid_pid, gain_range) = match model {
        DeviceModel::Mvx2u => ("14ED:1013", "0–60 dB"),
        DeviceModel::Mvx2uGen2 => ("14ED:1033", "0–60 dB"),
        DeviceModel::Mv6 => ("14ED:1026", "0–36 dB"),
        DeviceModel::Mv6Gen2 => ("14ED:1035", "0–36 dB"),
        DeviceModel::Mv7 => ("14ED:1012", "0–36 dB (1.5 dB steps)"),
        DeviceModel::Mv7Plus => ("14ED:1019", "0–36 dB"),
    };

    let mut lines = vec![
        Line::from(Span::styled(
            "  Device Information",
            Style::default().fg(C_TEXT).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled("  Manufacturer : ", Style::default().fg(C_DIM)),
            Span::styled("Shure Inc.", Style::default().fg(C_TEXT)),
        ]),
        Line::from(vec![
            Span::styled("  Model        : ", Style::default().fg(C_DIM)),
            Span::styled(model.display_name(), Style::default().fg(C_TEXT)),
        ]),
    ];

    // Device name (user-set) sits under Model so the panel reads "what it is and
    // what you call it", then the device-reported identifiers below. Name and
    // firmware are read over HID from the lock-class identity features; each is
    // shown only when the device reported it (otherwise the field stays "Unknown"
    // and the row is hidden), so we never display an empty field.
    // Where renaming works the row is always shown, so a device with no name
    // can be given one.
    if model.has_device_rename() {
        let focused = app.focus == Focus::DeviceName;
        let editing = app.editing_device_name;
        f.control(
            text_row(border.inner(area), lines.len() as u16),
            Focus::DeviceName,
        );
        let (name, name_style) = if editing {
            (
                format!("{}_", app.name_draft), // show cursor
                Style::default().fg(C_ACCENT).add_modifier(Modifier::BOLD),
            )
        } else {
            (ds.device_name.clone(), focused_style(focused))
        };
        lines.push(with_name_hint(
            vec![
                Span::styled("  Device Name  : ", Style::default().fg(C_DIM)),
                Span::styled(name, name_style),
            ],
            editing,
            focused,
            border.inner(area).width,
        ));
    } else if ds.device_name != "Unknown" {
        lines.push(Line::from(vec![
            Span::styled("  Device Name  : ", Style::default().fg(C_DIM)),
            Span::styled(&*ds.device_name, Style::default().fg(C_TEXT)),
        ]));
    }

    lines.push(Line::from(vec![
        Span::styled("  Serial No.   : ", Style::default().fg(C_DIM)),
        Span::styled(ds.display_serial(), Style::default().fg(C_TEXT)),
    ]));

    if ds.firmware_version != "Unknown" {
        // A focus stop only while there's an update to read about.
        let update = app.firmware_update().is_some();
        let focused = update && app.focus == Focus::Firmware;
        if update {
            f.control(
                text_row(border.inner(area), lines.len() as u16),
                Focus::Firmware,
            );
        }
        let inner_width = border.inner(area).width;
        let mut row = vec![
            Span::styled("  Firmware     : ", Style::default().fg(C_DIM)),
            Span::styled(&*ds.firmware_version, focused_style(focused)),
        ];
        // Nothing is added until Shure's archive answers, if it can't, or
        // while the device is lost: the version may be from before an
        // update, as for the badge (`App::firmware_update()`).
        match app
            .latest_firmware
            .as_ref()
            .filter(|_| app.device_connected)
            .and_then(|latest| latest.status(model, &ds.firmware_version))
        {
            Some(FirmwareStatus::UpToDate) => {
                row.push(Span::styled("  Up to date", Style::default().fg(C_SUCCESS)));
            }
            // Focused, the hint takes the room of "in the MOTIV mobile app",
            // which the notice it opens says, so it shows at 80 columns: focus
            // mustn't rely on the lime value alone. Unfocused, that suffix is
            // also left out whole when long versions would clip it.
            Some(FirmwareStatus::UpdateAvailable(newest)) => {
                let warn = Style::default().fg(C_WARN);
                row.push(Span::styled(format!("  Update {newest} available"), warn));
                if !focused {
                    push_if_fits(
                        &mut row,
                        Span::styled(" in the MOTIV mobile app", warn),
                        inner_width,
                    );
                }
            }
            None => {}
        }
        lines.push(with_hint(row, focused, "  [Enter] details", inner_width));
    }

    lines.push(Line::from(vec![
        Span::styled("  USB VID/PID  : ", Style::default().fg(C_DIM)),
        Span::styled(vid_pid, Style::default().fg(C_TEXT)),
    ]));

    // Which input the Level meter hears; amber when it may not be this device.
    if let Some(input) = &app.meter_input {
        let (text, color) = match input {
            MeterInput::Device(name) => (name.as_str(), C_TEXT),
            MeterInput::Default => ("System default input", C_WARN),
        };
        lines.push(Line::from(vec![
            Span::styled("  Meter Input  : ", Style::default().fg(C_DIM)),
            Span::styled(text, Style::default().fg(color)),
        ]));
    }

    // Device Actions before Capabilities: the long static list must not push
    // the only button on this tab off a short terminal.
    if app.supports_factory_reset() {
        let reset_focused = app.focus == Focus::FactoryReset;
        let (reset_label, reset_style) = if app.confirming_factory_reset {
            (
                "  [ Factory Reset ]  ← Press Enter to confirm",
                Style::default()
                    .fg(Color::Black)
                    .bg(C_ERROR)
                    .add_modifier(Modifier::BOLD),
            )
        } else if reset_focused {
            (
                "  [ Factory Reset ]",
                Style::default()
                    .fg(Color::Black)
                    .bg(C_ERROR)
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            ("  [ Factory Reset ]", Style::default().fg(C_ERROR))
        };
        let reset_row = text_row(border.inner(area), lines.len() as u16 + 3);
        f.control(
            Rect::new(reset_row.x, reset_row.y, reset_label.len() as u16, 1)
                .intersection(reset_row),
            Focus::FactoryReset,
        );
        lines.extend([
            Line::from(""),
            Line::from(Span::styled(
                "  Device Actions",
                Style::default().fg(C_TEXT).add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from(Span::styled(reset_label, reset_style)),
            Line::from(Span::styled(
                "    Resets all settings to factory defaults. Device will disconnect.",
                Style::default().fg(C_DIM),
            )),
        ]);
    }

    lines.extend([
        Line::from(""),
        Line::from(Span::styled(
            "  Capabilities",
            Style::default().fg(C_TEXT).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled("  Gain Range   : ", Style::default().fg(C_DIM)),
            Span::styled(gain_range, Style::default().fg(C_TEXT)),
        ]),
        Line::from(vec![
            Span::styled("  Presets      : ", Style::default().fg(C_DIM)),
            Span::styled("4 slots (host-side TOML)", Style::default().fg(C_TEXT)),
        ]),
    ]);

    let cap_rows: &[(&str, &str)] = match model {
        DeviceModel::Mvx2u => &[
            ("  Phantom Pwr  : ", "48V"),
            ("  EQ           : ", "5 bands, −8 to +6 dB in 2 dB steps"),
            ("  HPF          : ", "Off / 75 Hz / 150 Hz"),
            ("  Compressor   : ", "Off / Light / Medium / Heavy"),
            ("  Limiter      : ", "On / Off"),
            ("  Monitor Mix  : ", "0–100%"),
            ("  Auto Level   : ", "On / Off"),
            ("  Config Lock  : ", "On / Off"),
        ],
        DeviceModel::Mvx2uGen2 => &[
            ("  Phantom Pwr  : ", "48V"),
            (
                "  EQ           : ",
                "5 bands, −8 to +6 dB in 0.5 dB steps (Manual mode)",
            ),
            ("  HPF          : ", "Off / 75 Hz / 150 Hz"),
            (
                "  Compressor   : ",
                "Off / Light / Medium / Heavy (Manual mode)",
            ),
            ("  Limiter      : ", "On / Off (Manual mode)"),
            ("  Denoiser     : ", "On / Off"),
            ("  Popper Stop. : ", "On / Off"),
            (
                "  Tone         : ",
                "Dark (−100%) → Natural → Bright (+100%) (Auto mode)",
            ),
            ("  Gain Lock    : ", "On / Off (Manual mode)"),
            ("  Monitor Mix  : ", "Mic Level, Playback Level 0–100%"),
            ("  Auto Level   : ", "On / Off"),
        ],
        DeviceModel::Mv6 => &[
            ("  Denoiser     : ", "On / Off"),
            ("  Popper Stop. : ", "On / Off"),
            (
                "  Tone         : ",
                "Dark (−100%) → Natural → Bright (+100%)",
            ),
            ("  HPF          : ", "Off / 75 Hz / 150 Hz"),
            ("  Auto Level   : ", "On / Off"),
            ("  Gain Lock    : ", "On / Off (Manual mode)"),
            ("  Monitor Mix  : ", "Mic Level, Playback Level 0–100%"),
            ("  Mute Button  : ", "Works / Ignored"),
        ],
        DeviceModel::Mv6Gen2 => &[
            ("  Denoiser     : ", "On / Off, level 1–100%"),
            ("  Popper Stop. : ", "On / Off"),
            (
                "  Tone         : ",
                "Simple: Dark (−100%) → Natural → Bright (+100%)",
            ),
            (
                "  5-band EQ    : ",
                "Advanced tone mode, −8 to +6 dB in 2 dB steps",
            ),
            ("  HPF          : ", "Off / 75 Hz / 150 Hz"),
            ("  Auto Level   : ", "On / Off"),
            ("  Target Level : ", "Low / Med / High (Auto mode)"),
            ("  Adaptation   : ", "Slow / Fast (Auto mode)"),
            ("  Mic Preset   : ", "Speech / Singing / Instrument"),
            ("  Gain Lock    : ", "On / Off (Manual mode)"),
            ("  Monitor Mix  : ", "Mic Level, Playback Level 0–100%"),
            ("  Mute Button  : ", "Works / Ignored"),
        ],
        DeviceModel::Mv7 => &[
            (
                "  EQ           : ",
                "Flat / High Pass / Presence Boost / both",
            ),
            ("  Compressor   : ", "Off / Light / Medium / Heavy"),
            ("  Limiter      : ", "On / Off"),
            ("  Monitor Mix  : ", "0–100%"),
            ("  Auto Level   : ", "On / Off"),
            ("  Config Lock  : ", "On / Off"),
            ("  LED Panel    : ", "Live Meter / Night Mode"),
        ],
        DeviceModel::Mv7Plus => &[
            ("  Denoiser     : ", "On / Off"),
            ("  Popper Stop. : ", "On / Off"),
            (
                "  Tone         : ",
                "Dark (−100%) → Natural → Bright (+100%)",
            ),
            ("  HPF          : ", "Off / 75 Hz / 150 Hz"),
            ("  Compressor   : ", "Off / Light / Medium / Heavy"),
            ("  Limiter      : ", "On / Off"),
            ("  Mute Button  : ", "Works / Ignored (firmware 1.4.0+)"),
            ("  Monitor Mix  : ", "Mic Level, Playback Level 0–100%"),
            (
                "  Reverb       : ",
                "Plate / Hall / Studio; intensity 0–100%",
            ),
            (
                "  LED Panel    : ",
                "Behavior / Brightness / Theme / Custom RGB",
            ),
            ("  Auto Level   : ", "On / Off"),
        ],
    };

    for (label, value) in cap_rows {
        lines.push(Line::from(vec![
            Span::styled(*label, Style::default().fg(C_DIM)),
            Span::styled(*value, Style::default().fg(C_TEXT)),
        ]));
    }

    lines.extend([
        Line::from(""),
        Line::from(Span::styled(
            format!("  shurectl v{VERSION} — open-source Shure device configurator"),
            Style::default().fg(C_DIM),
        )),
    ]);

    let p = Paragraph::new(lines)
        .block(border)
        .style(Style::default().bg(C_BG));
    f.render_widget(p, area);
}

/// The command that opens the device with this serial, for a shell: in double
/// quotes, which every shell takes, when a USB serial shown in place of the
/// printed one has spaces ("MVX2U GEN 2#2-…"). `None` for characters a shell
/// could still act on inside them.
fn device_command(serial: &str) -> Option<String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    if serial.chars().all(plain) {
        Some(format!("shurectl --device {serial}"))
    } else if serial
        .chars()
        .all(|c| plain(c) || matches!(c, ' ' | '#' | ':' | '/' | '+' | '(' | ')'))
    {
        Some(format!("shurectl --device \"{serial}\""))
    } else {
        None
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Device picker
// ─────────────────────────────────────────────────────────────────────────────
/// The device picker (`picker.rs`), shown before the main screen when several
/// devices are connected, none is, or one is refused: one bordered row per device, the selected one in
/// the focus border, and how to skip the picker next time. Returns each drawn
/// row's area with its index in `picker.rows`, for clicks.
pub fn draw_picker(f: &mut Frame, picker: &Picker) -> Vec<(usize, Rect)> {
    if !fits(f.area()) {
        draw_too_small(f);
        return Vec::new();
    }
    let size = f.area();
    f.render_widget(Block::default().style(Style::default().bg(C_BG)), size);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // header
            Constraint::Min(0),    // devices
            Constraint::Length(1), // status
        ])
        .split(size);

    let header = Line::from(vec![
        Span::styled(
            "shurectl",
            Style::default().fg(C_ACCENT).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            if picker.rows.is_empty() {
                "  Waiting for a device"
            } else if picker.is_waiting() {
                "  No device shurectl can open"
            } else {
                "  Choose a device to open"
            },
            Style::default().fg(C_TEXT),
        ),
    ]);
    f.render_widget(
        Paragraph::new(header).style(Style::default().bg(C_SURFACE)),
        chunks[0],
    );

    // Three rows per device, then a blank row and the tip; scrolled so the
    // selected device shows when there are more than fit.
    let body = chunks[1].inner(Margin::new(1, 1));
    let fit = usize::from((body.height.saturating_sub(2) / 3).max(1));
    let first = (picker.selected + 1).saturating_sub(fit);
    // The name column, or "Can't open" for a device that wouldn't open (it
    // has no name then), "Busy" for one another shurectl held while its
    // labels were read, and "Not genuine" for one shurectl refuses; the
    // reason shows in the status bar when selected.
    fn middle(row: &PickerRow) -> (&str, Color) {
        match (&row.problem, row.name.as_deref()) {
            _ if row.not_genuine => ("Not genuine", C_WARN),
            (None, None) if row.busy => ("Busy", C_WARN),
            (Some(_), _) => ("Can't open", C_WARN),
            (None, name) => (name.unwrap_or_default(), C_TEXT),
        }
    }
    let middle_width = picker
        .rows
        .iter()
        .map(|row| Span::raw(middle(row).0).width())
        .max()
        .map_or(0, |width| width + 2);
    let mut areas = Vec::new();
    for (index, row) in picker.rows.iter().enumerate().skip(first).take(fit) {
        let area = Rect::new(body.x, body.y + 3 * (index - first) as u16, body.width, 3)
            .intersection(body);
        let (middle_text, middle_color) = middle(row);
        let spans = vec![
            Span::styled(
                format!("{:<19}", row.model.display_name()),
                Style::default().fg(C_TEXT).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{middle_text:<middle_width$}"),
                Style::default().fg(middle_color),
            ),
            Span::styled("S/N ", Style::default().fg(C_DIM)),
            Span::styled(
                row.serial.as_deref().unwrap_or("unknown"),
                Style::default().fg(C_TEXT),
            ),
        ];
        let block = focus_border(index == picker.selected).padding(Padding::horizontal(1));
        f.render_widget(Paragraph::new(Line::from(spans)).block(block), area);
        areas.push((index, area));
    }

    let shown = areas.len() as u16;
    let selected = picker.rows.get(picker.selected);
    if selected.is_some_and(|row| row.not_genuine) {
        // In place of the tip, which would skip the picker to a refusal.
        for (offset, why) in (3 * shown + 1..).zip(crate::device::NOT_GENUINE_WHY) {
            let line = Line::styled(format!(" {why}"), Style::default().fg(C_TEXT));
            f.render_widget(Paragraph::new(line), text_row(body, offset));
        }
    } else if let Some(command) = selected
        .filter(|row| row.problem.is_none())
        .and_then(|row| row.serial.as_deref())
        .and_then(device_command)
    {
        let tip = Line::from(vec![
            Span::styled(" Skip this next time: ", Style::default().fg(C_DIM)),
            Span::styled(command, Style::default().fg(C_TEXT)),
        ]);
        // Cut short, the command would name no device.
        if tip.width() <= usize::from(body.width) {
            f.render_widget(Paragraph::new(tip), text_row(body, 3 * shown + 1));
        }
    }
    if picker.rows.is_empty() {
        let lines = [
            Line::styled(
                " Connect your Shure device to get started.",
                Style::default().fg(C_TEXT),
            ),
            Line::from(vec![
                Span::styled(
                    " No device handy? Try the demo: ",
                    Style::default().fg(C_DIM),
                ),
                Span::styled("shurectl --demo", Style::default().fg(C_TEXT)),
            ]),
        ];
        for (offset, line) in (0..).step_by(2).zip(lines) {
            f.render_widget(Paragraph::new(line), text_row(body, offset));
        }
    }

    // Until a key or click reports something else, or shurectl is opening or
    // looking for devices, a selected device that wouldn't open, or whose name
    // another shurectl kept from being read, says why.
    let problem = picker
        .rows
        .get(picker.selected)
        .and_then(|row| {
            row.problem
                .as_deref()
                .or(row.busy.then_some(crate::picker::LABELS_BUSY))
        })
        .filter(|_| !picker.status_is_error && !picker.in_progress);
    let (msg, color) = match problem {
        Some(problem) => status_message(problem, true),
        None => status_message(&picker.status, picker.status_is_error),
    };
    f.render_widget(
        status_bar(
            msg,
            color,
            // Nothing listed can be opened, so Enter isn't offered.
            if picker.is_waiting() {
                (" [r] Rescan  [q] Quit", " [q] Quit", C_DIM)
            } else {
                (
                    " [↑↓] Select  [Enter] Open  [r] Rescan  [q] Quit",
                    " [Enter] Open  [q] Quit",
                    C_DIM,
                )
            },
            chunks[2].width,
        ),
        chunks[2],
    );
    areas
}

// ─────────────────────────────────────────────────────────────────────────────
// Help Overlay
// ─────────────────────────────────────────────────────────────────────────────
/// One help overlay row: the key column padded so every description lines up.
fn help_row(key: &str, description: &'static str) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("  {key:<19}"), Style::default().fg(C_TEXT)),
        Span::styled(description, Style::default().fg(C_DIM)),
    ])
}

/// The help overlay's lines for `model`; `firmware_key` adds the `u` row,
/// where `u` can open the firmware notice.
fn help_lines(model: DeviceModel, firmware_key: bool) -> Vec<Line<'static>> {
    let heading = |text| {
        Line::from(Span::styled(
            text,
            Style::default()
                .fg(C_TEXT)
                .add_modifier(Modifier::UNDERLINED),
        ))
    };
    // `f` only where the 5 bands can show (`App::eq_bands_shown()`).
    let flatten = match model {
        DeviceModel::Mvx2u | DeviceModel::Mvx2uGen2 => Some("Flatten 5-band EQ (EQ tab, Manual)"),
        DeviceModel::Mv6Gen2 => Some("Flatten 5-band EQ (EQ tab, Advanced)"),
        DeviceModel::Mv6 | DeviceModel::Mv7 | DeviceModel::Mv7Plus => None,
    };
    let mut lines = vec![
        heading("  Controls"),
        help_row("Tab / Shift+Tab", "Switch section"),
        help_row("↑ ↓ / k j", "Focus previous / next control"),
        help_row("← → / h l", "Decrease / increase value"),
        help_row("Enter / Space", "Toggle boolean / cycle option"),
    ];
    lines.extend(flatten.map(|text| help_row("f", text)));
    lines.extend([
        help_row("g", "Gain check (Main tab); Esc closes"),
        Line::from(""),
        heading("  General"),
        help_row("r", "Refresh state from device"),
    ]);
    lines.extend(firmware_key.then(|| help_row("u", "Firmware update details, if any")));
    lines.extend([
        help_row("?", "Toggle this help"),
        help_row("q / Ctrl+C", "Quit"),
        Line::from(""),
        heading("  Presets tab"),
        help_row("Enter (on name)", "Rename preset"),
        help_row("Enter (on actions)", "Load preset (shows changes first)"),
        help_row("s", "Save current settings to slot"),
        help_row("d / Delete", "Delete preset (on actions)"),
        // No spacer above on any model: with the `u` row the overlay fills
        // 80x24, and without it the footer stays where it is elsewhere.
        Line::from(Span::styled(
            "  Click: focus; click again: toggle or pick",
            Style::default().fg(C_DIM),
        )),
        Line::from(Span::styled(
            "  Wheel: adjust; click outside name: cancel",
            Style::default().fg(C_DIM),
        )),
    ]);
    lines
}

/// `firmware_key` adds the `u` row, where `u` can open the firmware notice.
fn draw_help_overlay(f: &mut UiFrame, model: DeviceModel, firmware_key: bool, area: Rect) {
    let title = Span::styled(
        "  Help  ",
        Style::default().fg(C_ACCENT).add_modifier(Modifier::BOLD),
    );
    draw_popup(
        f,
        area,
        title,
        "  ? or Esc to close  ",
        help_lines(model, firmware_key),
    );
}

/// What the header's update badge, `u`, or Enter on the Info tab's Firmware
/// row opens: the versions, and where to update, since shurectl never writes
/// firmware. That the MOTIV mobile app updates each compared model is
/// unconfirmed; the wording is the maintainer's (2026-11-29), as the readme's.
fn draw_firmware_notice(f: &mut UiFrame, installed: &str, newest: &str, area: Rect) {
    let text = Style::default().fg(C_TEXT);
    let version_row = |label: &'static str, version: &str| {
        Line::from(vec![
            Span::styled(label, Style::default().fg(C_DIM)),
            Span::styled(version.to_string(), text),
        ])
    };
    let lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            format!("  Update {newest} is available for this device."),
            text,
        )),
        Line::from(""),
        version_row("  Installed  : ", installed),
        version_row("  Latest     : ", newest),
        Line::from(""),
        Line::from(Span::styled(
            "  shurectl can't install firmware. Connect the device",
            text,
        )),
        Line::from(Span::styled(
            "  to your phone and update it in the MOTIV mobile app.",
            text,
        )),
        Line::from(""),
    ];
    // Lime, as help's: amber is for the caution itself, the header badge.
    let title = Span::styled(
        "  Firmware Update  ",
        Style::default().fg(C_ACCENT).add_modifier(Modifier::BOLD),
    );
    draw_popup(f, area, title, "  u or Esc to close  ", lines);
}

/// A double-bordered box centred on `area`, sized to its `lines` so it fits
/// the 80x24 `MIN_SIZE`, with how to close it in the bottom border.
fn draw_popup(
    f: &mut UiFrame,
    area: Rect,
    title: Span<'static>,
    close: &'static str,
    lines: Vec<Line<'static>>,
) {
    let close = Span::styled(close, Style::default().fg(C_DIM));
    let content_width = lines
        .iter()
        .map(Line::width)
        .max()
        .unwrap_or(0)
        .saturating_add(2); // mirror the two-space left margin
    let inner_width = content_width.max(title.width()).max(close.width());
    let popup_width = u16::try_from(inner_width.saturating_add(2))
        .unwrap_or(u16::MAX)
        .min(area.width.saturating_sub(4));
    let popup_height = (lines.len() as u16 + 2).min(area.height.saturating_sub(1));
    let x = area.x + area.width.saturating_sub(popup_width) / 2;
    let y = area.y + area.height.saturating_sub(popup_height) / 2;
    let popup_area = Rect::new(x, y, popup_width, popup_height);
    f.render_widget(Clear, popup_area);

    let popup = Paragraph::new(lines).block(
        Block::default()
            .title(title)
            .title_bottom(close)
            .borders(Borders::ALL)
            .border_type(BorderType::Double)
            .border_style(Style::default().fg(C_DIM))
            .style(Style::default().bg(C_SURFACE)),
    );
    f.render_widget(popup, popup_area);
}

/// An EQ band's gain, from tenths of a dB: "+2.0 dB".
fn eq_gain_text(gain_tenths: i16) -> String {
    format!("{:+.1} dB", f32::from(gain_tenths) / 10.0)
}

// ─────────────────────────────────────────────────────────────────────────────
// Preset load box
// ─────────────────────────────────────────────────────────────────────────────

/// Width of the load box's labels, colon excluded: the longest are "Playback Level"
/// and "LED Solid Theme".
const LOAD_LABEL_WIDTH: usize = 15;

/// A setting a preset load would change, as the load box lists it.
#[derive(Debug, PartialEq)]
struct LoadChange {
    label: String,
    old: String,
    new: String,
    /// The new value's colour: the Summary's for its row (LOCKED amber, ON
    /// green), white for values the Summary doesn't show, and amber for
    /// phantom power switching on, a caution where the Summary shows green.
    new_color: Color,
}

/// Whether a preset load writes settings its target mode doesn't use. The
/// binary models write every saved setting in either mode
/// (`apply_binary_preset()`); the MV7 switches mode first, then writes only
/// what that mode uses (`load_mv7_preset()`).
fn load_writes_every_mode(model: DeviceModel) -> bool {
    match model {
        DeviceModel::Mvx2u
        | DeviceModel::Mvx2uGen2
        | DeviceModel::Mv6
        | DeviceModel::Mv6Gen2
        | DeviceModel::Mv7Plus => true,
        DeviceModel::Mv7 => false,
    }
}

/// A Summary row's value in `state`, and when it takes effect: `None` for
/// now, or a note such as "in Manual" for a value `state` holds but its
/// mode doesn't use. Such values are looked up only where the
/// load writes them anyway (`load_writes_every_mode()`). `None` when the row
/// has no value in any of them.
fn row_as_loaded(
    state: &DeviceState,
    model: DeviceModel,
    row: SummaryRow,
) -> Option<(Span<'static>, Option<&'static str>)> {
    // Summary's "auto" placeholder stands for the device's own value, not a
    // saved one.
    let shown = |state: &DeviceState| {
        let placeholder = state.mode == InputMode::Auto && summary_auto_managed(model, row);
        (!placeholder)
            .then(|| summary_value(state, model, row))
            .flatten()
    };
    if let Some(span) = shown(state) {
        return Some((span, None));
    }
    if !load_writes_every_mode(model) {
        return None;
    }
    // A copy of the state in the mode that uses the row.
    let mut other_mode = state.clone();
    let note = match state.mode {
        InputMode::Manual => {
            other_mode.mode = InputMode::Auto;
            "in Auto"
        }
        InputMode::Auto => {
            other_mode.mode = InputMode::Manual;
            "in Manual"
        }
    };
    shown(&other_mode).map(|span| (span, Some(note)))
}

/// The settings `slot` saved that the device didn't answer for, which its load
/// skips. The MV7's reads the mic again first, so it may yet write them. Its
/// Limiter counts only in Manual: a load into Auto Level never sends it.
fn unread_in_load(app: &App, slot: &PresetSlot) -> Vec<&'static str> {
    let (model, state) = (app.device_model, &app.device_state);
    let limiter = slot.limiter_enabled.is_some()
        && state.limiter_enabled.is_none()
        && (load_writes_every_mode(model) || InputMode::from(slot.mode) == InputMode::Manual);
    let mute_button = model.has_mute_button()
        && slot.mute_btn_disabled.is_some()
        && state.mute_btn_disabled.is_none();
    let playback = app.playback_unread() && slot.saved_playback_mix() > 0;
    [
        (limiter, "Limiter"),
        (mute_button, "Mute Button"),
        (playback, "Playback Level"),
    ]
    .into_iter()
    .filter_map(|(unread, label)| unread.then_some(label))
    .collect()
}

/// The settings that loading would change from `current` to `target`: the
/// model's Summary rows in their order and wording (mute aside, which loads
/// leave alone), then what the Summary doesn't show. A value the load writes
/// but the target mode doesn't use carries a note ("30 dB (in Manual)").
/// `playback_read` is false while the Playback Level is unread, as a load
/// leaves it then.
fn load_changes(
    current: &DeviceState,
    target: &DeviceState,
    model: DeviceModel,
    playback_read: bool,
) -> Vec<LoadChange> {
    let mut changes = Vec::new();
    let mut add = |name: &str, old: String, new: String, new_color: Color| {
        if old != new {
            changes.push(LoadChange {
                label: format!("{name:<LOAD_LABEL_WIDTH$}: "),
                old,
                new,
                new_color,
            });
        }
    };
    let text = |span: Span<'static>| span.content.into_owned();
    for &row in summary_rows(model) {
        if row == SummaryRow::Muted {
            continue;
        }
        // A row the load doesn't write has nothing to show.
        let Some((new, note)) = row_as_loaded(target, model, row) else {
            continue;
        };
        let old = row_as_loaded(current, model, row)
            .map_or_else(|| "–".to_string(), |(span, _)| text(span));
        let new_color = if row == SummaryRow::Phantom && target.phantom_power {
            C_WARN
        } else {
            new.style.fg.unwrap_or(C_TEXT)
        };
        let new = text(new);
        if old == new {
            continue;
        }
        let name = row.label().trim_end_matches([' ', ':']);
        let new = match note {
            Some(note) => format!("{new} ({note})"),
            None => new,
        };
        add(name, old, new, new_color);
    }
    // The Summary shows the MV6 Gen 2's denoiser level only while it is on;
    // the load writes it either way.
    if model.has_denoiser_level()
        && !target.denoiser_enabled
        && current.denoiser_level != target.denoiser_level
    {
        add(
            "Denoiser Level",
            format!("{}%", current.denoiser_level),
            format!("{}% (when on)", target.denoiser_level),
            C_TEXT,
        );
    }
    // The MV6 Gen 2's Summary shows Tone as "5-band EQ" while its 5-band EQ is
    // in use; the load writes the Tone slider either way.
    let tone_modes = match model {
        DeviceModel::Mv6Gen2 => true,
        DeviceModel::Mvx2u
        | DeviceModel::Mvx2uGen2
        | DeviceModel::Mv6
        | DeviceModel::Mv7
        | DeviceModel::Mv7Plus => false,
    };
    if tone_modes && target.tone_advanced && current.tone != target.tone {
        add(
            "Tone Slider",
            tone_label(current.tone),
            format!("{} (in Simple tone)", tone_label(target.tone)),
            C_TEXT,
        );
    }
    let percent = |value: u8| format!("{value}%");
    if model.has_playback_mix() {
        add(
            "Mic Level",
            percent(current.monitor_mix),
            percent(target.monitor_mix),
            C_TEXT,
        );
    } else if model.monitor_mix_as_stored(current.monitor_mix)
        != model.monitor_mix_as_stored(target.monitor_mix)
    {
        // A balance, as the Main tab's Mic ◄─NN%─► Playback gauge shows it.
        // Compared as stored, as the MV7's load does (`setting_changes()`):
        // its 1% and 2% are 0%, so loading one over another changes nothing.
        add(
            "Monitor Mix",
            percent(current.monitor_mix),
            format!("{} (Mic ◄► Playback)", percent(target.monitor_mix)),
            C_TEXT,
        );
    }
    if model.has_playback_mix() && playback_read {
        add(
            "Playback Level",
            percent(current.playback_mix),
            percent(target.playback_mix),
            C_TEXT,
        );
    }
    let (eq_bands, band_switches) = match model {
        DeviceModel::Mvx2u => (true, true),
        DeviceModel::Mvx2uGen2 | DeviceModel::Mv6Gen2 => (true, false),
        DeviceModel::Mv6 | DeviceModel::Mv7 | DeviceModel::Mv7Plus => (false, false),
    };
    if eq_bands {
        // When the bands take effect, if not in the target's mode
        // (`App::eq_bands_shown()`).
        let unused = match model {
            DeviceModel::Mvx2u | DeviceModel::Mvx2uGen2 => {
                (target.mode == InputMode::Auto).then_some("in Manual")
            }
            DeviceModel::Mv6Gen2 => (!target.tone_advanced).then_some("in Advanced tone"),
            DeviceModel::Mv6 | DeviceModel::Mv7 | DeviceModel::Mv7Plus => None,
        };
        let noted = |old: &str, new: String| match unused {
            Some(note) if old != new => format!("{new} ({note})"),
            Some(_) | None => new,
        };
        for (index, (old, new)) in current.eq_bands.iter().zip(&target.eq_bands).enumerate() {
            let band = index + 1;
            let old_gain = eq_gain_text(old.gain_db);
            let new_gain = noted(&old_gain, eq_gain_text(new.gain_db));
            add(&format!("EQ Band {band}"), old_gain, new_gain, C_TEXT);
            if band_switches {
                let on_off = |on: bool| if on { "ON" } else { "OFF" }.to_string();
                let old_on = on_off(old.enabled);
                let new_on = noted(&old_on, on_off(new.enabled));
                add(&format!("EQ Band {band} On"), old_on, new_on, C_TEXT);
            }
        }
    }
    let led_panel = match model {
        DeviceModel::Mv7Plus => true,
        DeviceModel::Mvx2u
        | DeviceModel::Mvx2uGen2
        | DeviceModel::Mv6
        | DeviceModel::Mv6Gen2
        | DeviceModel::Mv7 => false,
    };
    if led_panel {
        let shown = |value: &dyn std::fmt::Display| value.to_string();
        let rgb = |[r, g, b]: [u8; 3]| format!("#{r:02X}{g:02X}{b:02X}");
        add(
            "LED Behavior",
            shown(&current.led_behavior),
            shown(&target.led_behavior),
            C_TEXT,
        );
        add(
            "LED Brightness",
            shown(&current.led_brightness),
            shown(&target.led_brightness),
            C_TEXT,
        );
        add(
            "LED Live Theme",
            shown(&current.led_live_theme),
            shown(&target.led_live_theme),
            C_TEXT,
        );
        add(
            "LED Solid Theme",
            shown(&current.led_solid_theme),
            shown(&target.led_solid_theme),
            C_TEXT,
        );
        add(
            "LED Pulse Theme",
            pulsing_theme_text(current.led_pulsing_theme),
            pulsing_theme_text(target.led_pulsing_theme),
            C_TEXT,
        );
        for (name, old, new) in [
            ("LED Solid", current.led_solid_rgb, target.led_solid_rgb),
            (
                "LED Pulsing",
                current.led_pulsing_rgb,
                target.led_pulsing_rgb,
            ),
            (
                "LED Edge",
                current.led_live_edge_rgb,
                target.led_live_edge_rgb,
            ),
            (
                "LED Middle",
                current.led_live_middle_rgb,
                target.led_live_middle_rgb,
            ),
            (
                "LED Interior",
                current.led_live_interior_rgb,
                target.led_live_interior_rgb,
            ),
        ] {
            add(name, rgb(old), rgb(new), C_TEXT);
        }
    }
    changes
}

/// What the rows a full load box leaves out are about: "LED, EQ bands, Reverb Type".
fn hidden_groups(changes: &[LoadChange]) -> String {
    let mut groups: Vec<&str> = Vec::new();
    for change in changes {
        let name = change.label.trim_end_matches([' ', ':']);
        let group = if name.starts_with("LED") {
            "LED"
        } else if name.starts_with("EQ Band") {
            "EQ bands"
        } else {
            name
        };
        if !groups.contains(&group) {
            groups.push(group);
        }
    }
    groups.join(", ")
}

/// The preset load box: what loading the slot would change, and Load and
/// Cancel buttons. Its buttons sit at its right edge, clear of the preset's
/// own Load button at the left of the card, so the second click of a
/// double-click on that button never loads: it lands outside the box and
/// cancels, or on the box's text and does nothing.
fn draw_preset_load_box(f: &mut UiFrame, app: &App, area: Rect) {
    let Some(index) = app.confirming_preset_load else {
        return;
    };
    let Some(slot) = &app.presets[index] else {
        return;
    };
    // The state the load would leave, fitted exactly as the load fits it.
    // A copy: the shown state changes only when the load runs.
    let mut target = app.device_state.clone();
    crate::presets::apply_preset_to_state(
        &slot.for_load(app.playback_unread()),
        &mut target,
        app.device_model,
    );
    let changes = load_changes(
        &app.device_state,
        &target,
        app.device_model,
        !app.playback_unread(),
    );

    let unread = unread_in_load(app, slot);

    // Two border rows, a blank row above and below the list, and the buttons.
    const FRAME_ROWS: u16 = 5;
    let width = 64u16.min(area.width.saturating_sub(4));
    let max_height = area.height.saturating_sub(2);
    let unread_rows = u16::from(!unread.is_empty());
    let room = usize::from(max_height.saturating_sub(FRAME_ROWS + unread_rows));
    let mut lines = vec![Line::from("")];
    if changes.is_empty() {
        lines.push(Line::from(Span::styled(
            if unread.is_empty() {
                " Matches the device: loading changes nothing."
            } else {
                " Everything that could be read matches the device."
            },
            Style::default().fg(C_DIM),
        )));
    } else {
        // Leave a row for "…and N more" when they don't all fit.
        let shown = if changes.len() > room {
            room.saturating_sub(1)
        } else {
            changes.len()
        };
        for change in &changes[..shown] {
            lines.push(Line::from(vec![
                Span::styled(format!(" {}", change.label), Style::default().fg(C_DIM)),
                Span::styled(change.old.clone(), Style::default().fg(C_DIM)),
                Span::styled(" → ", Style::default().fg(C_DIM)),
                Span::styled(change.new.clone(), Style::default().fg(change.new_color)),
            ]));
        }
        if shown < changes.len() {
            lines.push(Line::from(Span::styled(
                format!(
                    " …and {} more: {}",
                    changes.len() - shown,
                    hidden_groups(&changes[shown..])
                ),
                Style::default().fg(C_DIM),
            )));
        }
    }
    if !unread.is_empty() {
        lines.push(Line::from(Span::styled(
            format!(" Not read, so may be skipped: {}", unread.join(", ")),
            Style::default().fg(C_WARN),
        )));
    }
    lines.push(Line::from(""));

    const LOAD: &str = "[ Load ]";
    const CANCEL: &str = "[ Cancel ]";
    const GAP: u16 = 2;
    let height = (lines.len() as u16 + 3).min(max_height);
    let popup = Rect::new(
        area.x + area.width.saturating_sub(width) / 2,
        area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    );
    f.render_widget(Clear, popup);
    let block = Block::default()
        .title(Span::styled(
            format!("  Load \"{}\"?  ", slot.name),
            Style::default().fg(C_TEXT).add_modifier(Modifier::BOLD),
        ))
        .title_bottom(Span::styled(
            "  Enter load · Esc cancel  ",
            Style::default().fg(C_DIM),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Double)
        .border_style(Style::default().fg(C_DIM))
        .style(Style::default().bg(C_SURFACE));
    let inner = block.inner(popup);
    f.render_widget(Paragraph::new(lines).block(block), popup);

    // The buttons on the box's last inner row, right-aligned.
    let buttons_row = Rect {
        y: inner.bottom().saturating_sub(1),
        height: 1,
        ..inner
    };
    let cancel_width = CANCEL.len() as u16;
    let load_width = LOAD.len() as u16;
    let cancel = Rect {
        x: buttons_row.right().saturating_sub(cancel_width + 1),
        width: cancel_width,
        ..buttons_row
    };
    let load = Rect {
        x: cancel.x.saturating_sub(load_width + GAP),
        width: load_width,
        ..buttons_row
    };
    f.render_widget(
        Paragraph::new(Span::styled(
            LOAD,
            Style::default()
                .fg(Color::Black)
                .bg(C_ACCENT)
                .add_modifier(Modifier::BOLD),
        )),
        load,
    );
    f.render_widget(
        Paragraph::new(Span::styled(CANCEL, Style::default().fg(C_TEXT))),
        cancel,
    );
    f.hits.add(popup, Target::LoadBox);
    f.hits.add(load, Target::LoadButton);
    f.hits.add(cancel, Target::CancelButton);
}

// ─────────────────────────────────────────────────────────────────────────────
// Tests
// ─────────────────────────────────────────────────────────────────────────────

// ── Test and `--qa` support ───────────────────────────────────────────────────

/// FNV-1a over every cell's symbol and style. Unlike `DefaultHasher`, it
/// stays the same across Rust releases. Pins screens in the golden file and
/// in `--qa` scenarios.
#[cfg(any(test, feature = "qa"))]
pub fn buffer_hash(buffer: &ratatui::buffer::Buffer) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for cell in &buffer.content {
        let text = format!(
            "{}{:?}{:?}{:?}",
            cell.symbol(),
            cell.fg,
            cell.bg,
            cell.modifier
        );
        for byte in text.bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash
}

/// The palette constant a color is, by name, so `--qa` scenarios assert
/// `C_ERROR` rather than an RGB value. Aliases (`C_FOCUS`) resolve to the
/// constant they alias.
#[cfg(any(test, feature = "qa"))]
pub fn palette_name(color: Color) -> Option<&'static str> {
    [
        ("C_ACCENT", C_ACCENT),
        ("C_BG", C_BG),
        ("C_SURFACE", C_SURFACE),
        ("C_BORDER", C_BORDER),
        ("C_TEXT", C_TEXT),
        ("C_DIM", C_DIM),
        ("C_SUCCESS", C_SUCCESS),
        ("C_ERROR", C_ERROR),
        ("C_WARN", C_WARN),
        ("C_DISABLED", C_DISABLED),
        ("C_BLUE", C_BLUE),
        ("C_PLAYBACK_LEVEL", C_PLAYBACK_LEVEL),
    ]
    .into_iter()
    .find(|(_, palette)| *palette == color)
    .map(|(name, _)| name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    const MODELS: [DeviceModel; 6] = [
        DeviceModel::Mvx2u,
        DeviceModel::Mvx2uGen2,
        DeviceModel::Mv6,
        DeviceModel::Mv6Gen2,
        DeviceModel::Mv7,
        DeviceModel::Mv7Plus,
    ];

    /// An unread Playback Level holds a default, so it shows as Unknown, never
    /// as a level, at 120x40 and 80x24, on the MV6, whose read is optional.
    #[test]
    fn unread_playback_level_shows_unknown() {
        let app = App {
            device_model: DeviceModel::Mv6,
            device_state: crate::protocol::DeviceState {
                mode: InputMode::Manual,
                playback_mix: 0,
                ..crate::protocol::DeviceState::default()
            },
            unread_gets: vec![crate::protocol::cmd_get_mv7_playback_mix(0)],
            ..App::default()
        };
        for (width, height) in [(120, 40), MIN_SIZE] {
            let (text, _) = render_text(draw, &app, width, height);
            let row = text
                .lines()
                .find(|line| line.contains("Playback Level"))
                .unwrap_or_default();
            assert!(
                row.contains("Unknown") && !row.contains('%'),
                "{width}x{height}: {row:?}"
            );
        }
    }

    /// The Info tab's Capabilities list is static text, so it can't read
    /// `mute_button_firmware()`; check that it names the same firmware.
    #[test]
    fn info_tab_names_the_mute_button_firmware() {
        for model in MODELS {
            let Some(firmware) = model.mute_button_firmware() else {
                continue;
            };
            let app = App {
                device_model: model,
                active_tab: Tab::Info,
                ..App::default()
            };
            let (text, _) = render_text(draw, &app, 120, 40);
            let row = format!("Works / Ignored (firmware {firmware}+)");
            assert!(
                text.contains(&row),
                "{model:?} Info tab lacks {row:?}:\n{text}"
            );
        }
    }

    /// The firmware status shows in full at 80x24, on every model the archive
    /// is compared for, and on no other (firmware.rs `only_compared_models_are_looked_up`).
    #[test]
    fn info_tab_shows_the_firmware_status() {
        let latest = || {
            crate::firmware::latest_for_tests(&[
                ("mvx2u-gen2", "1.12.0"),
                ("MV6", "1.12.0"),
                ("mv6-gen2", "1.12.0"),
                ("mv7plus", "1.12.0"),
            ])
        };
        for model in MODELS {
            for (installed, status) in [
                (
                    "1.11.0.123",
                    "Update 1.12.0 available in the MOTIV mobile app",
                ),
                ("1.12.0.123", "Up to date"),
            ] {
                let app = App {
                    device_model: model,
                    active_tab: Tab::Info,
                    device_state: crate::protocol::DeviceState {
                        firmware_version: installed.into(),
                        ..crate::protocol::DeviceState::default()
                    },
                    latest_firmware: Some(latest()),
                    ..App::default()
                };
                let (text, _) = render_text(draw, &app, MIN_SIZE.0, MIN_SIZE.1);
                let row = format!("Firmware     : {installed}  {status}");
                assert_eq!(
                    text.contains(&row),
                    crate::firmware::is_compared(model),
                    "{model:?} Info tab, {row:?}:\n{text}"
                );
                let badge = text
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .contains("[↑ UPDATE 1.12.0]");
                assert_eq!(
                    badge,
                    crate::firmware::is_compared(model) && installed.starts_with("1.11"),
                    "{model:?} header with {installed}:\n{text}"
                );
            }
        }
    }

    /// Long 4-part hotfix versions (e.g. 1.10.0.21 → 1.10.0.22) drop the
    /// unfocused "in the MOTIV mobile app" suffix whole rather than clipping
    /// mid-word at 80x24, and show it again once the terminal is wide enough.
    #[test]
    fn info_tab_drops_firmware_app_suffix_whole_when_versions_are_long() {
        for model in MODELS
            .into_iter()
            .filter(|&m| crate::firmware::is_compared(m))
        {
            let mut app = App {
                device_model: model,
                active_tab: Tab::Info,
                focus: Focus::DeviceName,
                device_state: crate::protocol::DeviceState {
                    firmware_version: "1.10.0.21".into(),
                    ..crate::protocol::DeviceState::default()
                },
                latest_firmware: Some(crate::firmware::newest_for_every_model("1.10.0.22")),
                ..App::default()
            };
            let firmware_row = |app: &App, width: u16| -> String {
                let (text, _) = render_text(draw, app, width, MIN_SIZE.1);
                text.lines()
                    .find(|line| line.contains("Firmware     :"))
                    .unwrap_or_default()
                    .trim_matches(['│', ' '])
                    .to_string()
            };
            // At 80 and 81 columns (76 and 77 inner), the 78-col full row
            // would clip "app"; it drops the suffix whole instead.
            for width in [MIN_SIZE.0, MIN_SIZE.0 + 1] {
                assert_eq!(
                    firmware_row(&app, width),
                    "Firmware     : 1.10.0.21  Update 1.10.0.22 available",
                    "{model:?} unfocused at width {width}"
                );
            }
            // At 82 columns (78 inner), the full suffix fits and shows.
            assert_eq!(
                firmware_row(&app, MIN_SIZE.0 + 2),
                "Firmware     : 1.10.0.21  Update 1.10.0.22 available in the MOTIV mobile app",
                "{model:?} unfocused at width 82"
            );
            // Focused at 80 columns, the hint still fits beside the short suffix.
            app.focus = Focus::Firmware;
            assert_eq!(
                firmware_row(&app, MIN_SIZE.0),
                "Firmware     : 1.10.0.21  Update 1.10.0.22 available  [Enter] details",
                "{model:?} focused at width 80"
            );
        }
    }

    /// At 80 columns the badge shows whatever the device is called: the S/N
    /// gives way to it whole, then the name is cut. A click on it, not on the
    /// space beside it, is the badge's.
    #[test]
    fn header_badge_shows_beside_any_name() {
        let long_name = "N".repeat(crate::protocol::DEVICE_NAME_MAX_LEN);
        for (name, serial_shown) in [("Podcast", true), (long_name.as_str(), false)] {
            let mut app = App {
                device_model: DeviceModel::Mvx2uGen2,
                latest_firmware: Some(crate::firmware::newest_for_every_model("1.3.0")),
                ..App::default()
            };
            app.device_state.firmware_version = "1.2.0.6".into();
            app.device_state.device_name = name.into();
            let (text, hits) = render_text(draw, &app, MIN_SIZE.0, MIN_SIZE.1);
            let header = text.lines().next().unwrap_or_default();
            assert!(header.contains("[↑ UPDATE 1.3.0]"), "{header:?}");
            assert_eq!(header.contains("S/N:"), serial_shown, "{header:?}");
            // Every character before the badge is one cell wide.
            let byte = header.rfind('[').unwrap_or_default();
            let column = header[..byte].chars().count() as u16;
            assert_eq!(hits.target_at(column, 0), Some(Target::FirmwareBadge));
            assert_eq!(hits.target_at(column - 1, 0), None, "the space before it");
        }
    }

    #[test]
    fn summary_rows_keep_the_shared_order() {
        for model in MODELS {
            // Strictly increasing: in the shared order, and no row listed twice.
            let rows = summary_rows(model);
            assert!(rows.windows(2).all(|pair| pair[0] < pair[1]), "{model:?}");
        }
    }

    #[test]
    fn mvx2u_gen2_summary_shows_eq_in_manual_and_tone_in_auto() {
        let mut app = App {
            device_model: DeviceModel::Mvx2uGen2,
            device_state: crate::protocol::DeviceState {
                mode: InputMode::Manual,
                ..crate::protocol::DeviceState::default()
            },
            ..App::default()
        };
        let (flat, _) = render_text(draw, &app, MIN_SIZE.0, MIN_SIZE.1);
        assert!(flat.contains("EQ          : Flat"), "{flat}");
        assert!(!flat.contains("Tone        :"), "{flat}");

        app.device_state.eq_bands[2].gain_db = -15;
        let (custom, _) = render_text(draw, &app, MIN_SIZE.0, MIN_SIZE.1);
        assert!(custom.contains("EQ          : Custom"), "{custom}");
        assert!(!custom.contains("Tone        :"), "{custom}");

        app.device_state.mode = InputMode::Auto;
        let (auto, _) = render_text(draw, &app, MIN_SIZE.0, MIN_SIZE.1);
        assert!(auto.contains("Tone        : Natural"), "{auto}");
        assert!(!auto.contains("EQ          :"), "{auto}");
    }

    #[test]
    fn mvx2u_gen2_info_tab_qualifies_mode_restricted_capabilities() {
        let app = App {
            device_model: DeviceModel::Mvx2uGen2,
            active_tab: Tab::Info,
            ..App::default()
        };
        let (text, _) = render_text(draw, &app, 120, 40);
        for expected in [
            "EQ           : 5 bands, −8 to +6 dB in 0.5 dB steps (Manual mode)",
            "Compressor   : Off / Light / Medium / Heavy (Manual mode)",
            "Limiter      : On / Off (Manual mode)",
            "Tone         : Dark (−100%) → Natural → Bright (+100%) (Auto mode)",
            "Gain Lock    : On / Off (Manual mode)",
        ] {
            assert!(
                text.contains(expected),
                "MVX2U Gen 2 Info tab lacks {expected:?}:\n{text}"
            );
        }
    }

    // ── Rendering smoke test ──────────────────────────────────────────────────

    #[test]
    fn every_tab_renders_for_every_model_and_mode() {
        use ratatui::{Terminal, backend::TestBackend};

        for model in MODELS {
            for mode in [InputMode::Manual, InputMode::Auto] {
                for tab in Tab::ALL {
                    let mut app = App {
                        device_model: model,
                        active_tab: tab,
                        help_visible: tab == Tab::Info,
                        ..App::default()
                    };
                    app.device_state.mode = mode;
                    // Off-grid and out-of-range gain must still render.
                    app.device_state.gain_tenths = 9999;
                    let mut terminal = Terminal::new(TestBackend::new(120, 40)).expect("terminal");
                    terminal
                        .draw(|f| {
                            draw(f, &app);
                        })
                        .unwrap_or_else(|e| panic!("{model:?} {mode:?} {tab:?}: {e}"));
                }
            }
        }
    }

    // ── Render golden file ────────────────────────────────────────────────────

    const GOLDEN_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/ui_renders.golden");

    fn render_hash(app: &App) -> u64 {
        use ratatui::{Terminal, backend::TestBackend};

        let mut terminal = Terminal::new(TestBackend::new(120, 40)).expect("terminal");
        terminal
            .draw(|f| {
                draw(f, app);
            })
            .expect("draw");
        buffer_hash(terminal.backend().buffer())
    }

    /// Calls `visit` with a label and the app for every model, mode, tab, focus
    /// and mute/lock/tone state, the MV7+ Custom LED zones, and the help overlay.
    fn for_each_screen(mut visit: impl FnMut(&str, &App)) {
        for model in MODELS {
            let tone_modes: &[bool] = match model {
                DeviceModel::Mv6Gen2 => &[false, true],
                DeviceModel::Mvx2u
                | DeviceModel::Mvx2uGen2
                | DeviceModel::Mv6
                | DeviceModel::Mv7
                | DeviceModel::Mv7Plus => &[false],
            };
            let states = [InputMode::Manual, InputMode::Auto]
                .into_iter()
                .flat_map(|mode| {
                    tone_modes.iter().flat_map(move |&adv| {
                        [(false, false), (true, true)]
                            .map(|(muted, locked)| (mode, adv, muted, locked))
                    })
                });
            for (mode, tone_advanced, muted, locked) in states {
                for (tab, led_custom) in Tab::ALL
                    .into_iter()
                    .map(|tab| (tab, false))
                    .chain([(Tab::Led, true)])
                {
                    let mut app = App {
                        device_model: model,
                        active_tab: if tab == Tab::Main {
                            Tab::Info
                        } else {
                            Tab::Main
                        },
                        ..App::default()
                    };
                    let state = &mut app.device_state;
                    state.mode = mode;
                    state.tone_advanced = tone_advanced;
                    state.muted = muted;
                    state.locked = locked;
                    state.mv6_gain_locked = locked;
                    state.gain_tenths = 240;
                    for (band, gain_db) in state.eq_bands.iter_mut().zip([-80, -20, 0, 20, 60]) {
                        band.gain_db = gain_db;
                    }
                    if led_custom {
                        // The tallest LED layout: three zones of R/G/B sliders.
                        state.led_behavior = LedBehavior::Live;
                        state.led_live_theme = LedLiveTheme::Custom;
                    }
                    if app.is_tab_hidden(tab) || (led_custom && model == DeviceModel::Mv7) {
                        continue;
                    }
                    // A locked tab can't be selected and shows only its notice.
                    let tab_locked = app.is_tab_locked(tab);
                    app.select_tab(tab);
                    app.active_tab = tab;
                    let bands: &[usize] = if tab == Tab::Eq && app.eq_bands_shown() {
                        &[0, 2]
                    } else {
                        &[0]
                    };
                    let start = app.focus;
                    for &band in bands {
                        app.eq_selected_band = band;
                        app.focus = start;
                        let ring = if tab_locked {
                            vec![app.focus]
                        } else {
                            app.focus_ring()
                        };
                        for focus in ring {
                            app.focus = focus;
                            let led = if led_custom { " led=custom" } else { "" };
                            visit(
                                &format!(
                                    "{model:?} {mode:?} adv={tone_advanced} muted={muted} \
                                     locked={locked} {tab:?}{led} band={band} {focus:?}"
                                ),
                                &app,
                            );
                        }
                    }
                }
            }
            let help = App {
                device_model: model,
                help_visible: true,
                ..App::default()
            };
            visit(&format!("{model:?} help"), &help);
            for muted in [false, true] {
                let mut never_read = App {
                    device_model: model,
                    settings_never_read: true,
                    // Advice and version only when the device answered.
                    never_read_answered: muted,
                    never_read_firmware: muted.then(|| "1.1.0.21".to_string()),
                    state_unread: true,
                    focus: Focus::Mute,
                    ..App::default()
                };
                never_read.device_state.muted = muted;
                visit(&format!("{model:?} never read muted={muted}"), &never_read);
            }
            let waiting = App {
                device_model: model,
                settings_never_read: true,
                waiting_for_device: true,
                state_unread: true,
                focus: Focus::Mute,
                ..App::default()
            };
            visit(&format!("{model:?} waiting for device"), &waiting);
            let unreachable = App {
                device_model: model,
                settings_never_read: true,
                device_connected: false,
                state_unread: true,
                focus: Focus::Mute,
                ..App::default()
            };
            visit(&format!("{model:?} never read disconnected"), &unreachable);
            for (name, check) in gain_check_states() {
                let mut app = App {
                    device_model: model,
                    focus: Focus::GainCheck,
                    gain_check: Some(check),
                    ..App::default()
                };
                app.device_state.mode = InputMode::Manual;
                app.device_state.gain_tenths = 240;
                app.device_state.mv6_gain_locked = true;
                visit(&format!("{model:?} gain check {name}"), &app);
                // On the system default input the suggestion warns instead.
                if let Some(GainCheck::Done(outcome)) = &mut app.gain_check
                    && name == "raise"
                {
                    outcome.own_input = false;
                    visit(
                        &format!("{model:?} gain check {name} on the default input"),
                        &app,
                    );
                }
            }
            for (name, app) in preset_load_states(model) {
                visit(&format!("{model:?} preset load {name}"), &app);
            }
            for (name, app) in firmware_update_states(model) {
                visit(&format!("{model:?} firmware update {name}"), &app);
            }
        }
    }

    /// The device on 1.2.0.6 with 1.3.0 out: the header badge over Main, the
    /// Info tab with its Firmware row focused, and the notice open. Models the
    /// archive isn't compared for show none of it.
    fn firmware_update_states(model: DeviceModel) -> Vec<(&'static str, App)> {
        let state = |active_tab, focus, firmware_notice_visible| {
            let mut app = App {
                device_model: model,
                active_tab,
                focus,
                firmware_notice_visible,
                latest_firmware: Some(crate::firmware::newest_for_every_model("1.3.0")),
                ..App::default()
            };
            app.device_state.firmware_version = "1.2.0.6".into();
            app
        };
        vec![
            ("main", state(Tab::Main, Focus::Mode, false)),
            ("info", state(Tab::Info, Focus::Firmware, false)),
            ("notice", state(Tab::Main, Focus::Mode, true)),
        ]
    }

    /// The preset load box open on slot 1: with a preset that changes every
    /// setting it can (the most rows, so overflow at 80x24), and with one that
    /// matches the device.
    fn preset_load_states(model: DeviceModel) -> Vec<(&'static str, App)> {
        let current = App {
            device_model: model,
            active_tab: Tab::Presets,
            focus: Focus::PresetActions(0),
            confirming_preset_load: Some(0),
            ..App::default()
        };
        let mut changed = current.device_state.clone();
        changed.mode = InputMode::Manual;
        changed.gain_tenths = 400;
        changed.phantom_power = true;
        changed.compressor = CompressorPreset::Heavy;
        changed.denoiser_enabled = true;
        changed.monitor_mix = 30;
        changed.playback_mix = 70;
        changed.tone = 3;
        for (band, gain) in changed.eq_bands.iter_mut().zip([-40, -20, 0, 20, 40]) {
            band.gain_db = gain;
            band.enabled = !band.enabled;
        }
        changed.led_behavior = LedBehavior::Pulsing;
        changed.led_solid_rgb = [255, 0, 0];
        changed.led_pulsing_rgb = [0, 255, 0];
        changed.led_live_edge_rgb = [0, 0, 255];
        let preset = |state: &DeviceState| {
            let mut app = App {
                device_model: model,
                active_tab: Tab::Presets,
                focus: Focus::PresetActions(0),
                confirming_preset_load: Some(0),
                ..App::default()
            };
            app.presets[0] = Some(PresetSlot::from_device_state("Podcast", state, model));
            app
        };
        let matching = preset(&current.device_state);
        vec![("changes", preset(&changed)), ("matches", matching)]
    }

    /// A load's rows as "label old → new", for comparing in tests.
    fn change_rows(changes: &[LoadChange]) -> Vec<String> {
        changes
            .iter()
            .map(|change| format!("{}{} → {}", change.label, change.old, change.new))
            .collect()
    }

    #[test]
    fn load_changes_show_what_the_load_writes_in_either_mode() {
        let manual = DeviceState {
            mode: InputMode::Manual,
            gain_tenths: 240,
            ..DeviceState::default()
        };
        let auto = DeviceState {
            mode: InputMode::Auto,
            ..manual.clone()
        };
        let louder = |state: &DeviceState| DeviceState {
            gain_tenths: 600,
            ..state.clone()
        };
        let model = DeviceModel::Mvx2uGen2;
        // Auto to Auto, only the gain different: written, so listed.
        let rows = change_rows(&load_changes(&auto, &louder(&auto), model, true));
        assert_eq!(rows, ["Gain           : 24 dB → 60 dB (in Manual)"]);
        // Manual to Auto with a louder gain: the mode and the gain.
        let rows = change_rows(&load_changes(&manual, &louder(&auto), model, true));
        assert_eq!(
            rows,
            [
                "Mode           : Manual → Auto Level",
                "Gain           : 24 dB → 60 dB (in Manual)",
            ]
        );
        // The MV7 writes the gain only in Manual (load_mv7_preset()); its mode
        // command carries mic position and tone.
        let rows = change_rows(&load_changes(
            &manual,
            &louder(&auto),
            DeviceModel::Mv7,
            true,
        ));
        assert_eq!(
            rows,
            [
                "Mode           : Manual → Auto Level",
                "Position       : – → Near",
                "Tone           : – → Natural",
            ]
        );
        // Auto-managed rows show the saved value, not "auto".
        let compressed = DeviceState {
            compressor: CompressorPreset::Heavy,
            ..auto.clone()
        };
        let rows = change_rows(&load_changes(&auto, &compressed, model, true));
        assert_eq!(rows, ["Compressor     : Off → Heavy (in Manual)"]);
    }

    #[test]
    fn load_changes_name_the_balance_and_a_denoiser_level_while_off() {
        let current = DeviceState {
            mode: InputMode::Manual,
            monitor_mix: 50,
            denoiser_level: 80,
            ..DeviceState::default()
        };
        let target = DeviceState {
            monitor_mix: 30,
            denoiser_level: 40,
            ..current.clone()
        };
        let rows = change_rows(&load_changes(&current, &target, DeviceModel::Mvx2u, true));
        assert_eq!(rows, ["Monitor Mix    : 50% → 30% (Mic ◄► Playback)"]);
        let rows = change_rows(&load_changes(&current, &target, DeviceModel::Mv6Gen2, true));
        // Same level on both sides: nothing to list, though the note differs.
        let same_level = DeviceState {
            denoiser_level: current.denoiser_level,
            ..target.clone()
        };
        assert!(
            !change_rows(&load_changes(
                &current,
                &same_level,
                DeviceModel::Mv6Gen2,
                true
            ))
            .iter()
            .any(|row| row.starts_with("Denoiser Level"))
        );
        assert_eq!(
            rows,
            [
                "Denoiser Level : 80% → 40% (when on)",
                "Mic Level      : 50% → 30%",
            ]
        );
    }

    #[test]
    fn load_changes_compare_the_mv7_balance_as_stored() {
        let at = |monitor_mix| DeviceState {
            mode: InputMode::Manual,
            monitor_mix,
            ..DeviceState::default()
        };
        // The MV7 stores 1% and 2% as 0%: loading one over another changes
        // nothing, either way round (#231).
        for (from, to) in [(0, 1), (0, 2), (1, 0), (2, 1)] {
            let rows = change_rows(&load_changes(&at(from), &at(to), DeviceModel::Mv7, true));
            assert!(rows.is_empty(), "{from}% → {to}%: {rows:?}");
        }
        let rows = change_rows(&load_changes(&at(0), &at(3), DeviceModel::Mv7, true));
        assert_eq!(rows, ["Monitor Mix    : 0% → 3% (Mic ◄► Playback)"]);
        // The MVX2U Gen 1's balance stores every percent.
        let rows = change_rows(&load_changes(&at(0), &at(1), DeviceModel::Mvx2u, true));
        assert_eq!(rows, ["Monitor Mix    : 0% → 1% (Mic ◄► Playback)"]);
    }

    #[test]
    fn load_changes_show_the_mv6_gen2_tone_slider_behind_the_5_band_eq() {
        let current = DeviceState {
            mode: InputMode::Manual,
            tone_advanced: true,
            ..DeviceState::default()
        };
        let brighter = DeviceState {
            tone: 3,
            ..current.clone()
        };
        let model = DeviceModel::Mv6Gen2;
        // Both on the 5-band EQ: the slider's change still shows.
        let rows = change_rows(&load_changes(&current, &brighter, model, true));
        assert_eq!(
            rows,
            ["Tone Slider    : Natural → 30% Bright (in Simple tone)"]
        );
        // Simple to Advanced: the mode, and the slider behind it.
        let simple = DeviceState {
            tone_advanced: false,
            ..current.clone()
        };
        let rows = change_rows(&load_changes(&simple, &brighter, model, true));
        assert_eq!(
            rows,
            [
                "Tone           : Natural → 5-band EQ",
                "Tone Slider    : Natural → 30% Bright (in Simple tone)",
            ]
        );
    }

    #[test]
    fn hidden_groups_name_what_the_overflow_holds() {
        let change = |name: &str| LoadChange {
            label: format!("{name:<LOAD_LABEL_WIDTH$}: "),
            old: String::new(),
            new: String::new(),
            new_color: C_TEXT,
        };
        let hidden = [
            change("EQ Band 4"),
            change("EQ Band 5"),
            change("LED Solid"),
            change("Reverb Type"),
            change("LED Edge"),
        ];
        assert_eq!(hidden_groups(&hidden), "EQ bands, LED, Reverb Type");
    }

    #[test]
    fn load_changes_lists_what_a_load_would_change() {
        let current = DeviceState {
            mode: InputMode::Manual,
            gain_tenths: 240,
            ..DeviceState::default()
        };
        assert!(load_changes(&current, &current, DeviceModel::Mvx2uGen2, true).is_empty());

        let mut target = current.clone();
        target.gain_tenths = 400;
        target.phantom_power = true;
        target.monitor_mix = 80;
        target.playback_mix = 20;
        target.eq_bands[1].gain_db = 20;
        target.muted = !current.muted;
        let changes = load_changes(&current, &target, DeviceModel::Mvx2uGen2, true);
        let rows: Vec<_> = changes
            .iter()
            .map(|change| {
                format!(
                    "{}{} → {}{}",
                    change.label,
                    change.old,
                    change.new,
                    if change.new_color == C_WARN {
                        " (caution)"
                    } else {
                        ""
                    }
                )
            })
            .collect();
        // Summary order and wording; mute left out, as loads leave it alone.
        assert_eq!(
            rows,
            [
                "Gain           : 24 dB → 40 dB",
                "Phantom        : OFF → 48V ON (caution)",
                "EQ             : Flat → Custom",
                format!("Mic Level      : {}% → 80%", current.monitor_mix).as_str(),
                format!("Playback Level : {}% → 20%", current.playback_mix).as_str(),
                "EQ Band 2      : +0.0 dB → +2.0 dB",
            ]
        );
        // An unread Playback Level is left out, as the load leaves it.
        let unread = load_changes(&current, &target, DeviceModel::Mvx2uGen2, false);
        assert!(
            !unread
                .iter()
                .any(|change| change.label.starts_with("Playback"))
        );
        // Models without bands or Playback Level list neither.
        let mv7 = load_changes(&current, &target, DeviceModel::Mv7, true);
        assert!(!mv7.iter().any(|change| change.label.starts_with("EQ Band")
            || change.label.starts_with("Playback")
            || change.label.starts_with("Phantom")));
    }

    /// The gain check card's states: listening, and each kind of result.
    fn gain_check_states() -> Vec<(&'static str, GainCheck)> {
        use crate::gain_check::{Advice, Listening, Outcome};

        let mut listening = Listening::new(240, true);
        listening.loudest_x10 = Some(-184);
        let done = |loudest_x10, advice| {
            GainCheck::Done(Outcome {
                loudest_x10,
                gain_tenths: 240,
                advice,
                own_input: true,
            })
        };
        vec![
            ("listening", GainCheck::Listening(listening)),
            ("raise", done(Some(-180), Advice::Change(300))),
            ("clipping", done(Some(-3), Advice::Change(130))),
            ("set", done(Some(-300), Advice::Change(240))),
            ("good", done(Some(-131), Advice::Good)),
            ("at max", done(Some(-400), Advice::AtLimit { raise: true })),
            ("at 0 dB", done(Some(-20), Advice::AtLimit { raise: false })),
            ("no signal", done(None, Advice::NoSignal)),
        ]
    }

    /// One line per screen from `for_each_screen()` and `picker_screens()`,
    /// with a hash of its render.
    fn render_all() -> String {
        use std::fmt::Write;

        let mut out = String::new();
        for_each_screen(|label, app| {
            writeln!(out, "{label} {:016x}", render_hash(app)).expect("write to String");
        });
        for (label, picker) in picker_screens() {
            let (_, _, hash) = render_picker(&picker, 120, 40);
            writeln!(out, "{label} {hash:016x}").expect("write to String");
        }
        out
    }

    /// The device picker's screens: two devices, either one selected; one
    /// that couldn't be opened, with the longest name; one refused as not
    /// genuine; and none.
    fn picker_screens() -> Vec<(&'static str, Picker)> {
        use crate::picker::{PickerRow, sample_rows};

        let mut second = Picker::new(sample_rows());
        second.selected = 1;
        let mut rows = sample_rows();
        rows[0].name = Some("N".repeat(crate::protocol::DEVICE_NAME_MAX_LEN));
        rows.push(PickerRow {
            path: "/dev/hidraw7".into(),
            model: DeviceModel::Mv6Gen2,
            serial: None,
            name: None,
            problem: Some("Cannot open /dev/hidraw7: device busy".into()),
            not_genuine: false,
            busy: false,
        });
        let mut problem = Picker::new(rows);
        problem.selected = 2;
        let mut busy_rows = sample_rows();
        busy_rows[1].name = None;
        busy_rows[1].busy = true;
        let mut busy = Picker::new(busy_rows);
        busy.selected = 1;
        let mut refused = Picker::new(sample_rows());
        refused.set_err("Cannot open /dev/hidraw3: device busy");
        let not_genuine = Picker::new(vec![PickerRow {
            path: "/dev/hidraw4".into(),
            model: DeviceModel::Mv7,
            serial: Some("MV7#1-0123456789abcdef".into()),
            name: None,
            problem: Some(crate::device::NOT_GENUINE.into()),
            not_genuine: true,
            busy: false,
        }]);
        vec![
            ("picker first", Picker::new(sample_rows())),
            ("picker second", second),
            ("picker problem", problem),
            ("picker busy", busy),
            ("picker refused", refused),
            ("picker not genuine", not_genuine),
            ("picker empty", Picker::new(Vec::new())),
        ]
    }

    /// The text, row click areas and hash of a `width`×`height` picker render.
    fn render_picker(
        picker: &Picker,
        width: u16,
        height: u16,
    ) -> (String, Vec<(usize, Rect)>, u64) {
        use ratatui::{Terminal, backend::TestBackend};

        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        let mut areas = Vec::new();
        terminal
            .draw(|f| {
                areas = draw_picker(f, picker);
            })
            .expect("draw");
        let buffer = terminal.backend().buffer();
        (buffer_text(buffer), areas, buffer_hash(buffer))
    }

    /// Every picker screen shows each device's model, name, serial and problem,
    /// and the tip, in full at `MIN_SIZE`, and each drawn row is its click area.
    #[test]
    fn the_picker_fits_the_min_size() {
        let (width, height) = MIN_SIZE;
        for (label, picker) in picker_screens() {
            let (text, areas, _) = render_picker(&picker, width, height);
            assert_eq!(areas.len(), picker.rows.len(), "{label}");
            for (index, area) in &areas {
                let row = &picker.rows[*index];
                let line: String = text
                    .lines()
                    .nth(usize::from(area.y + 1))
                    .unwrap_or_default()
                    .into();
                let mut expected = vec![row.model.display_name()];
                expected.extend(row.name.as_deref());
                expected.extend(row.problem.as_ref().map(|_| {
                    if row.not_genuine {
                        "Not genuine"
                    } else {
                        "Can't open"
                    }
                }));
                expected.extend(row.busy.then_some("Busy"));
                expected.push(row.serial.as_deref().unwrap_or("unknown"));
                for part in expected {
                    assert!(
                        line.contains(part),
                        "{label}: {part:?} missing from {line:?}"
                    );
                }
            }
            let selected = picker.rows.get(picker.selected);
            if selected.is_some_and(|row| row.not_genuine) {
                for why in crate::device::NOT_GENUINE_WHY {
                    assert!(text.contains(why), "{label}: {why:?} missing\n{text}");
                }
                assert!(!text.contains("Skip this next time"), "{label}\n{text}");
            } else if let Some(serial) = selected.and_then(|row| row.serial.as_deref()) {
                let tip = format!("Skip this next time: shurectl --device {serial}");
                assert!(text.contains(&tip), "{label}: no tip\n{text}");
            }
            let status = match picker.rows.get(picker.selected).and_then(|row| {
                row.problem
                    .as_deref()
                    .or(row.busy.then_some(crate::picker::LABELS_BUSY))
            }) {
                Some(problem) if !picker.status_is_error => problem,
                Some(_) | None => picker.status.as_str(),
            };
            assert!(text.contains(status), "{label}: no status\n{text}");
            if picker.rows.is_empty() {
                for part in ["Connect your Shure device", "Try the demo: shurectl --demo"] {
                    assert!(text.contains(part), "{label}: {part:?} missing\n{text}");
                }
            }
        }
    }

    #[test]
    fn a_line_too_wide_for_its_card_ends_in_an_ellipsis() {
        assert_eq!(cut_to("24 dB · HPF Off", 15), "24 dB · HPF Off");
        assert_eq!(cut_to("24 dB · HPF Off", 14), "24 dB · HPF O…");
        assert_eq!(cut_to("24 dB · HPF Off", 7), "24 dB…");
        assert_eq!(cut_to("日本語", 5), "日本…");
        assert_eq!(cut_to("日本語", 4), "日…");
    }

    /// Opening a busy device, or one that couldn't be opened before, shows
    /// that it is being opened, not the reason from the last scan.
    #[test]
    fn the_picker_shows_what_it_is_doing_over_a_rows_reason() {
        let (width, height) = MIN_SIZE;
        for (label, mut picker) in picker_screens() {
            picker.set_in_progress("Opening Shure MV7+…");
            let (text, _, _) = render_picker(&picker, width, height);
            assert!(text.contains("Opening Shure MV7+…"), "{label}\n{text}");
            // Done, a row with a reason says it again.
            picker.set_ok("3 Shure devices found.");
            let (text, _, _) = render_picker(&picker, width, height);
            let reason = picker
                .rows
                .get(picker.selected)
                .is_some_and(|row| row.problem.is_some() || row.busy);
            assert_eq!(
                !text.contains("3 Shure devices found."),
                reason,
                "{label}\n{text}"
            );
        }
    }

    /// With more devices than fit, the list scrolls to keep the selected one
    /// on screen, and draws no row past the status bar.
    #[test]
    fn the_picker_scrolls_to_the_selected_device() {
        let mut rows = Vec::new();
        for _ in 0..5 {
            rows.extend(crate::picker::sample_rows());
        }
        for (i, row) in rows.iter_mut().enumerate() {
            row.path = format!("/dev/hidraw{i}");
        }
        let mut picker = Picker::new(rows);
        picker.selected = 9;
        let (width, height) = MIN_SIZE;
        let (text, areas, _) = render_picker(&picker, width, height);
        assert!(areas.iter().any(|(index, _)| *index == 9), "{text}");
        assert!(
            areas.iter().all(|(_, area)| area.bottom() < height - 1),
            "{text}"
        );
        assert!(text.contains("shurectl --device 4FA19000331"), "{text}");
    }

    #[test]
    fn a_too_small_picker_shows_only_the_needed_size() {
        let picker = Picker::new(crate::picker::sample_rows());
        let (text, areas, _) = render_picker(&picker, MIN_SIZE.0 - 1, MIN_SIZE.1);
        assert!(text.contains("Terminal size too small:"), "{text}");
        assert!(areas.is_empty());
    }

    /// The text of a `width`×`height` render of `app` by `render` (`draw` or
    /// `draw_ui`), one line per row, and its click targets.
    fn render_text(
        render: fn(&mut Frame, &App) -> HitMap,
        app: &App,
        width: u16,
        height: u16,
    ) -> (String, HitMap) {
        use ratatui::{Terminal, backend::TestBackend};

        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        let mut hits = HitMap::default();
        terminal
            .draw(|f| {
                hits = render(f, app);
            })
            .expect("draw");
        (buffer_text(terminal.backend().buffer()), hits)
    }

    /// A rendered buffer's text, one line per row.
    fn buffer_text(buffer: &ratatui::buffer::Buffer) -> String {
        let mut text = String::new();
        for row in buffer.content.chunks(usize::from(buffer.area.width.max(1))) {
            for cell in row {
                text.push_str(cell.symbol());
            }
            text.push('\n');
        }
        text
    }

    /// The click targets and word counts a `width`×`height` render shows, leaving
    /// out what may be cut short: the status bar (it falls back to a short hint),
    /// the hints beside the focused control (the status bar and help list those
    /// keys), and the Info tab's static Capabilities list below its controls.
    fn visible_content(
        app: &App,
        width: u16,
        height: u16,
    ) -> (BTreeSet<String>, BTreeMap<String, usize>) {
        const FOCUS_HINTS: [&str; 9] = [
            "[Enter] cycle",
            "[Enter] toggle",
            "[Enter] gain check",
            "[Enter] cancel",
            "◄ ► or ←→ to adjust",
            "◄ ► to adjust",
            "◄ ► to change band",
            "[Enter] rename",
            "[Enter] details",
        ];
        let (text, hits) = render_text(draw_ui, app, width, height);
        let targets: BTreeSet<String> = (0..height.saturating_sub(1))
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .filter_map(|(x, y)| hits.target_at(x, y))
            .map(|target| format!("{target:?}"))
            .collect();
        let mut text: String = text
            .lines()
            .take(usize::from(height.saturating_sub(1)))
            .collect::<Vec<_>>()
            .join("\n");
        if app.active_tab == Tab::Info
            && let Some(capabilities) = text.find("Capabilities")
        {
            text.truncate(capabilities);
        }
        for hint in FOCUS_HINTS {
            text = text.replace(hint, " ");
        }
        // Borders and bar glyphs separate words but aren't words themselves.
        let mut words: BTreeMap<String, usize> = BTreeMap::new();
        for word in text
            .split(|c: char| !(c.is_ascii_alphanumeric() || ".%+-:/[]".contains(c)))
            .filter(|word| !word.is_empty())
        {
            *words.entry(word.to_string()).or_default() += 1;
        }
        (targets, words)
    }

    /// Every screen shows all of its content at `MIN_SIZE`, and a focused
    /// control's key hint either shows whole or is left out, never cut mid-word.
    /// Presets are empty here: a saved one's summary line may be cut at 80 columns.
    #[test]
    fn every_screen_fits_the_min_size() {
        let (width, height) = MIN_SIZE;
        for_each_screen(|label, app| {
            let (text, _) = render_text(draw, app, width, height);
            if app.help_visible {
                // The popup is sized to its lines: every non-empty row shows
                // in full, with its two-space right margin inside the border.
                let firmware_key = crate::firmware::is_compared(app.device_model) && !app.demo_mode;
                for line in help_lines(app.device_model, firmware_key) {
                    let row: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
                    if !row.is_empty() {
                        assert!(
                            text.contains(&format!("║{row}  ")),
                            "{label}: {row:?} clipped or missing\n{text}"
                        );
                    }
                }
                for chrome in ["  Help  ", "  ? or Esc to close  "] {
                    assert!(text.contains(chrome), "{label}: {chrome:?} missing\n{text}");
                }
                return;
            }
            if app.firmware_notice_open() {
                // The notice covers the tab: all of its text shows.
                for row in [
                    "Firmware Update",
                    "Update 1.3.0 is available for this device.",
                    "Installed  : 1.2.0.6",
                    "Latest     : 1.3.0",
                    "shurectl can't install firmware. Connect the device",
                    "to your phone and update it in the MOTIV mobile app.",
                    "u or Esc to close",
                ] {
                    assert!(text.contains(row), "{label}: {row:?} missing\n{text}");
                }
                return;
            }
            if app.confirming_preset_load.is_some() {
                // The box covers the tab: its title, buttons and keys show.
                for row in ["Load \"Podcast\"?", "[ Load ]", "[ Cancel ]", "Enter load"] {
                    assert!(text.contains(row), "{label}: {row:?} missing\n{text}");
                }
                return;
            }
            let (wide_targets, wide_words) = visible_content(app, 160, 60);
            let (narrow_targets, narrow_words) = visible_content(app, width, height);
            let mut lost: Vec<String> = wide_targets.difference(&narrow_targets).cloned().collect();
            for (word, wide_count) in &wide_words {
                let narrow_count = narrow_words.get(word).copied().unwrap_or(0);
                if narrow_count < *wide_count {
                    lost.push(format!("{word} ({narrow_count}/{wide_count})"));
                }
            }
            assert!(
                lost.is_empty(),
                "{label} at {width}x{height} loses {lost:?}"
            );
            let body: String = text
                .lines()
                .take(usize::from(height - 1))
                .collect::<Vec<_>>()
                .join("\n");
            // What may follow each hint's start before the frame; a bare "◄ ►"
            // is the Denoiser level's own marker.
            for (start, endings) in [
                (
                    "[Enter]",
                    &[
                        "cycle",
                        "toggle",
                        "rename",
                        "Load",
                        "gain check",
                        "cancel",
                        "details",
                    ][..],
                ),
                (
                    "◄ ►",
                    &["", "to adjust", "or ←→ to adjust", "to change band"][..],
                ),
            ] {
                for (at, _) in body.match_indices(start) {
                    let rest = &body[at + start.len()..];
                    let rest = rest[..rest.find(['│', '┃', '\n']).unwrap_or(rest.len())].trim();
                    assert!(
                        endings
                            .iter()
                            .any(|ending| rest.starts_with(ending) && !ending.is_empty()
                                || rest.is_empty() && ending.is_empty()),
                        "{label}: a hint is cut short at {:?}\n{text}",
                        body[at..].chars().take(20).collect::<String>()
                    );
                }
            }
        });
    }

    /// `draw_popup()` widens to its longest line with symmetric two-space
    /// margins: long firmware versions never clip against the right border.
    /// `every_screen_fits_the_min_size` checks the help popup's lines.
    #[test]
    fn popups_size_to_their_widest_line() {
        let newest = "10000.20000.30000.40000";
        let mut app = App {
            device_model: DeviceModel::Mv6Gen2,
            firmware_notice_visible: true,
            latest_firmware: Some(crate::firmware::newest_for_every_model(newest)),
            ..App::default()
        };
        app.device_state.firmware_version = "1.0.0.1".into();
        let line = format!("║  Update {newest} is available for this device.  ║");
        for (width, height) in [(120, 40), MIN_SIZE] {
            let (text, _) = render_text(draw, &app, width, height);
            assert!(
                text.contains(&line),
                "firmware notice at {width}x{height} missing {line:?}\n{text}"
            );
        }
    }

    #[test]
    fn device_name_hints_drop_whole_instead_of_clipping() {
        const EDIT_HINT: &str = "[Enter] save  [Esc/click outside] cancel";
        const RENAME_HINT: &str = "[Enter] rename";
        let max_name = "A".repeat(crate::protocol::DEVICE_NAME_MAX_LEN);

        for model in MODELS.into_iter().filter(|m| m.has_device_rename()) {
            let render_row = |app: &App, width: u16, height: u16| {
                let (text, _) = render_text(draw, app, width, height);
                let row = text
                    .lines()
                    .find(|line| line.contains("Device Name"))
                    .expect("Device Name row")
                    .to_string();
                let status = text.lines().last().unwrap_or_default().to_string();
                (row, status)
            };

            // 76-col inner width at 80x24: 17 ("  Device Name  : ") + 17 (16 chars + '_')
            // + 42 (edit hint) = 76 fits; 17 chars overflows by 1 and must drop whole.
            for (draft, expect_hint) in [
                ("A".repeat(16), true),
                ("A".repeat(17), false),
                ("Fake Shure MV6 Gen 2".to_string(), false),
                (max_name.clone(), false),
            ] {
                let app = App {
                    device_model: model,
                    active_tab: Tab::Info,
                    focus: Focus::DeviceName,
                    editing_device_name: true,
                    name_draft: draft.clone(),
                    ..App::default()
                };
                let (row, status) = render_row(&app, MIN_SIZE.0, MIN_SIZE.1);
                assert!(row.contains(&format!("{draft}_")), "{model:?}: {row:?}");
                assert_eq!(row.contains(EDIT_HINT), expect_hint, "{model:?}: {row:?}");
                if !expect_hint {
                    assert!(!row.contains('['), "{model:?}: clipped hint in {row:?}");
                }
                assert!(status.contains("[Enter] save"), "{model:?}: {status:?}");
            }

            // At 120x40 even the longest allowed draft fits the inline edit hint.
            let wide_app = App {
                device_model: model,
                active_tab: Tab::Info,
                focus: Focus::DeviceName,
                editing_device_name: true,
                name_draft: max_name.clone(),
                ..App::default()
            };
            let (row, _) = render_row(&wide_app, 120, 40);
            assert!(row.contains(EDIT_HINT), "{model:?}: {row:?}");

            // Focused (not editing): short name shows "[Enter] rename", overlong drops it whole.
            for (name, expect_hint) in [("A".repeat(43), true), ("A".repeat(44), false)] {
                let mut app = App {
                    device_model: model,
                    active_tab: Tab::Info,
                    focus: Focus::DeviceName,
                    ..App::default()
                };
                app.device_state.device_name = name;
                let (row, _) = render_row(&app, MIN_SIZE.0, MIN_SIZE.1);
                assert_eq!(row.contains(RENAME_HINT), expect_hint, "{model:?}: {row:?}");
                if !expect_hint {
                    assert!(!row.contains('['), "{model:?}: clipped hint in {row:?}");
                }
            }
        }
    }

    #[test]
    fn preset_name_hints_drop_whole_instead_of_clipping() {
        const EDIT_HINT: &str = "[Enter] save  [Esc/click outside] cancel";
        const RENAME_HINT: &str = "[Enter] rename";

        let make_app = |model: DeviceModel, name: &str, editing: bool, draft: &str| {
            let mut app = App {
                device_model: model,
                active_tab: Tab::Presets,
                focus: Focus::PresetName(0),
                editing_preset_name: editing,
                editing_preset_index: 0,
                name_draft: draft.to_string(),
                ..App::default()
            };
            app.presets[0] = Some(PresetSlot::from_device_state(
                name,
                &app.device_state,
                model,
            ));
            app
        };

        let render_row = |app: &App, width: u16, height: u16| {
            let (text, _) = render_text(draw, app, width, height);
            let mut lines = text.lines();
            lines
                .find(|line| line.contains("Preset 1"))
                .expect("Preset 1 border");
            let row = lines.next().expect("Preset 1 name row").to_string();
            let status = text.lines().last().unwrap_or_default().to_string();
            (row, status)
        };

        for model in MODELS {
            // 74-col inner width at 80x24: 2 ("  ") + 30 (29 ASCII + '_') + 42 (edit hint) = 74
            // fits; 30 and 40 ASCII chars overflow and drop the inline hint whole.
            for (draft, expect_hint) in [
                ("A".repeat(29), true),
                ("A".repeat(30), false),
                ("A".repeat(40), false),
            ] {
                let app = make_app(model, "Voice", true, &draft);
                let (row, status) = render_row(&app, MIN_SIZE.0, MIN_SIZE.1);
                assert!(row.contains(&format!("{draft}_")), "{model:?}: {row:?}");
                assert_eq!(row.contains(EDIT_HINT), expect_hint, "{model:?}: {row:?}");
                if !expect_hint {
                    assert!(!row.contains('['), "{model:?}: clipped hint in {row:?}");
                }
                assert!(status.contains("[Enter] save"), "{model:?}: {status:?}");
            }

            // Focused (not editing) with double-width CJK characters:
            // 2 + 28*2 + 16 = 74 fits; 29 and 32 CJK chars overflow and drop "[Enter] rename".
            for (name, expect_hint) in [
                ("あ".repeat(28), true),
                ("あ".repeat(29), false),
                ("あ".repeat(32), false),
            ] {
                let app = make_app(model, &name, false, "");
                let (row, _) = render_row(&app, MIN_SIZE.0, MIN_SIZE.1);
                assert_eq!(row.contains(RENAME_HINT), expect_hint, "{model:?}: {row:?}");
                if !expect_hint {
                    assert!(!row.contains('['), "{model:?}: clipped hint in {row:?}");
                }
            }

            // At 120x40 (114-col inner width): 40 ASCII fits; 40 CJK (2 + 81 + 42 = 125) drops.
            let ascii_wide = make_app(model, "Voice", true, &"A".repeat(40));
            let (row, _) = render_row(&ascii_wide, 120, 40);
            assert!(row.contains(EDIT_HINT), "{model:?}: {row:?}");

            let cjk_wide = make_app(model, "Voice", true, &"あ".repeat(40));
            let (row, _) = render_row(&cjk_wide, 120, 40);
            assert!(!row.contains('['), "{model:?}: clipped hint in {row:?}");
        }
    }

    #[test]
    fn too_small_terminal_shows_only_the_needed_size() {
        let app = App::default();
        let (width, height) = MIN_SIZE;
        let (text, hits) = render_text(draw, &app, width + 73, height - 1);
        assert!(text.contains("Terminal size too small:"), "{text}");
        assert!(
            text.contains(&format!("Width = {} Height = {}", width + 73, height - 1)),
            "{text}"
        );
        assert!(text.contains("Needed for shurectl:"), "{text}");
        assert!(
            text.contains(&format!("Width = {width} Height = {height}")),
            "{text}"
        );
        assert_eq!(hits.target_at(width / 2, height / 2), None);
        let (text, _) = render_text(draw, &app, width, height);
        assert!(!text.contains("too small"), "{text}");
    }

    /// Proves a refactor leaves every screen unchanged. After an intended visual
    /// change, regenerate with `UPDATE_GOLDEN=1 cargo test renders_match_golden`
    /// and check the screens it lists in `--demo`.
    #[test]
    fn renders_match_golden() {
        use std::collections::HashSet;

        let actual = render_all();
        if std::env::var_os("UPDATE_GOLDEN").is_some() {
            std::fs::write(GOLDEN_PATH, &actual).expect("write golden file");
            return;
        }
        let golden = std::fs::read_to_string(GOLDEN_PATH).unwrap_or_default();
        let golden_lines: HashSet<&str> = golden.lines().collect();
        let actual_lines: HashSet<&str> = actual.lines().collect();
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
            "{} golden lines differ; rerun with UPDATE_GOLDEN=1 if intended:\n{}",
            diff.len(),
            diff[..diff.len().min(40)].join("\n")
        );
    }

    fn header_text(app: &App) -> String {
        use ratatui::{Terminal, backend::TestBackend};
        let mut terminal = Terminal::new(TestBackend::new(120, 40)).expect("terminal");
        terminal
            .draw(|f| {
                draw(f, app);
            })
            .expect("draw");
        let buffer = terminal.backend().buffer();
        (0..buffer.area.width)
            .map(|x| buffer[(x, 0)].symbol().to_string())
            .collect()
    }

    #[test]
    fn header_shows_connection_state() {
        let connected = App::default();
        assert!(header_text(&connected).contains("[CONNECTED]"));

        let unplugged = App {
            device_connected: false,
            ..App::default()
        };
        let text = header_text(&unplugged);
        assert!(text.contains("[DISCONNECTED]"), "{text}");
        assert!(!text.contains("[CONNECTED]"), "{text}");

        let demo = App {
            demo_mode: true,
            device_connected: false,
            ..App::default()
        };
        assert!(header_text(&demo).contains("[DEMO"));
    }

    #[test]
    fn gen1_eq_enable_highlights_label_and_shows_hint_when_focused() {
        use ratatui::{Terminal, backend::TestBackend};

        for (width, height) in [MIN_SIZE, (120, 40)] {
            for (focus, expected_fg, expects_hint) in [
                (Focus::EqEnable, C_FOCUS, true),
                (Focus::EqBandSelect, C_DIM, false),
            ] {
                let mut app = App {
                    device_model: DeviceModel::Mvx2u,
                    active_tab: Tab::Eq,
                    focus,
                    ..App::default()
                };
                app.device_state.mode = InputMode::Manual;
                let mut terminal =
                    Terminal::new(TestBackend::new(width, height)).expect("terminal");
                terminal
                    .draw(|f| {
                        draw(f, &app);
                    })
                    .expect("draw");
                let buffer = terminal.backend().buffer();
                let text = buffer_text(buffer);
                assert_eq!(
                    text.contains("[Enter] toggle"),
                    expects_hint,
                    "{focus:?} at {width}x{height}:\n{text}"
                );
                let (eq_x, eq_y) = text
                    .lines()
                    .enumerate()
                    .find_map(|(y, line)| {
                        line.find("EQ:").map(|byte| {
                            (
                                u16::try_from(line[..byte].chars().count()).expect("col"),
                                u16::try_from(y).expect("row"),
                            )
                        })
                    })
                    .expect("EQ: label on screen");
                assert_eq!(
                    buffer[(eq_x, eq_y)].fg,
                    expected_fg,
                    "{focus:?} at {width}x{height}"
                );
            }
        }
    }

    // ── enum_options ──────────────────────────────────────────────────────────
    //
    // Single source of truth for the ▶ marker on every Enter-cycled control
    // (HPF, Compressor, Reverb Type, the MV7 EQ preset) on every model, so a bug
    // here is a bug on every Dynamics and Reverb tab at once.

    #[test]
    fn enum_options_marks_nothing_when_current_is_absent() {
        // Guards the Gen 1 Auto case, where a control can hold a value the
        // rendered list does not offer: no row should be marked rather than
        // defaulting the marker onto the first one.
        let opts = enum_options(
            &[HpfFrequency::Hz75, HpfFrequency::Hz150],
            HpfFrequency::Off,
        );
        assert!(opts.iter().all(|(_, selected)| !*selected));
    }

    // ── format_dbfs ───────────────────────────────────────────────────────────

    #[test]
    fn format_dbfs_omits_sign_at_zero_and_marks_positive_peaks() {
        for (x10, expected) in [
            (-600, "-60.0"),
            (-125, "-12.5"),
            (-1, "-0.1"),
            (0, "0.0"),
            (1, "+0.1"),
            (15, "+1.5"),
            (200, "+20.0"),
        ] {
            assert_eq!(format_dbfs(x10), expected, "{x10} tenths");
        }
    }

    #[test]
    fn meter_and_gain_check_format_zero_and_over_full_scale_dbfs_the_same() {
        use crate::gain_check::{Advice, Outcome};

        let now = std::time::Instant::now();
        for (x10, expected, forbidden) in [(0, "0.0", Some("+0.0")), (15, "+1.5", None)] {
            let mut app = App {
                device_model: DeviceModel::Mvx2uGen2,
                meter_clock: Some(now),
                ..App::default()
            };
            app.device_state.mode = InputMode::Manual;
            app.peak_window.lock().expect("peak_window").push(now, x10);
            app.gain_check = Some(GainCheck::Done(Outcome {
                loudest_x10: Some(x10),
                gain_tenths: 240,
                advice: Advice::Change(120),
                own_input: true,
            }));

            for (width, height) in [(120, 40), MIN_SIZE] {
                let (text, _) = render_text(draw, &app, width, height);
                assert!(
                    text.contains(&format!("{expected} dBFS")),
                    "{x10} at {width}x{height}: missing meter reading\n{text}"
                );
                assert!(
                    text.contains(&format!("pk {expected}")),
                    "{x10} at {width}x{height}: missing peak-hold reading\n{text}"
                );
                assert!(
                    text.contains(&format!("Clipping at   {expected} dBFS")),
                    "{x10} at {width}x{height}: missing gain-check reading\n{text}"
                );
                if let Some(bad) = forbidden {
                    assert!(
                        !text.contains(bad),
                        "{x10} at {width}x{height}: unexpected {bad:?}\n{text}"
                    );
                }
            }
        }
    }

    /// Advice other than a gain to try holds only for the gain and the mic it
    /// was heard with.
    #[test]
    fn gain_check_advice_names_a_changed_gain_and_the_default_input() {
        use crate::gain_check::{Advice, Outcome};

        for (advice, says) in [
            (Advice::Good, "Gain looks right."),
            (Advice::AtLimit { raise: true }, "at its maximum"),
            (Advice::AtLimit { raise: false }, "Gain is at 0 dB"),
        ] {
            let mut app = App {
                device_model: DeviceModel::Mvx2uGen2,
                ..App::default()
            };
            app.device_state.mode = InputMode::Manual;
            app.device_state.gain_tenths = 240;
            app.gain_check = Some(GainCheck::Done(Outcome {
                loudest_x10: Some(-120),
                gain_tenths: 240,
                advice,
                own_input: false,
            }));
            let (width, height) = MIN_SIZE;
            let (text, _) = render_text(draw, &app, width, height);
            assert!(text.contains(says), "{text}");
            assert!(text.contains("Heard the default input"), "{text}");

            app.device_state.gain_tenths = 100;
            let (text, _) = render_text(draw, &app, width, height);
            assert!(!text.contains(says), "{text}");
            assert!(text.contains("Gain changed: check again."), "{text}");
        }
    }

    #[test]
    fn every_mv7_eq_preset_fits_the_summary_at_the_min_size() {
        for (eq_preset, shown) in [
            (EqPreset::Flat, "Flat"),
            (EqPreset::HighPass, "High Pass"),
            (EqPreset::PresenceBoost, "Presence Boost"),
            (EqPreset::HighPassPresenceBoost, "HP + Presence"),
        ] {
            let mut app = App {
                device_model: DeviceModel::Mv7,
                ..App::default()
            };
            app.device_state.mode = InputMode::Manual;
            app.device_state.eq_preset = eq_preset;
            let (text, _) = render_text(draw, &app, MIN_SIZE.0, MIN_SIZE.1);
            assert!(text.contains(shown), "{shown} is cut\n{text}");
        }
    }

    #[test]
    fn the_picker_tip_is_a_command_a_shell_takes() {
        assert_eq!(
            device_command("ABC-123").as_deref(),
            Some("shurectl --device ABC-123")
        );
        assert_eq!(
            device_command("MVX2U GEN 2#2-0123").as_deref(),
            Some("shurectl --device \"MVX2U GEN 2#2-0123\"")
        );
        for unsafe_serial in ["a$HOME", "a\"b", "a`id`", "a\\b"] {
            assert_eq!(device_command(unsafe_serial), None);
        }
    }

    #[test]
    fn load_changes_say_when_eq_bands_take_effect() {
        let current = DeviceState {
            mode: InputMode::Auto,
            ..DeviceState::default()
        };
        let mut target = current.clone();
        target.eq_bands[1].gain_db = 20;
        for (model, row) in [
            (
                DeviceModel::Mvx2u,
                "EQ Band 2      : +0.0 dB → +2.0 dB (in Manual)",
            ),
            (
                DeviceModel::Mvx2uGen2,
                "EQ Band 2      : +0.0 dB → +2.0 dB (in Manual)",
            ),
            (
                DeviceModel::Mv6Gen2,
                "EQ Band 2      : +0.0 dB → +2.0 dB (in Advanced tone)",
            ),
        ] {
            let rows = change_rows(&load_changes(&current, &target, model, true));
            assert!(rows.contains(&row.to_string()), "{model:?}: {rows:?}");
        }
        // In use, or unchanged, a band has no note.
        target.mode = InputMode::Manual;
        let manual = DeviceState {
            mode: InputMode::Manual,
            ..current
        };
        let rows = change_rows(&load_changes(
            &manual,
            &target,
            DeviceModel::Mvx2uGen2,
            true,
        ));
        assert!(
            rows.contains(&"EQ Band 2      : +0.0 dB → +2.0 dB".to_string()),
            "{rows:?}"
        );
    }

    // ── meter_color ───────────────────────────────────────────────────────────

    #[test]
    fn meter_color_is_green_below_minus_12_amber_below_minus_3_then_red() {
        for (dbfs, color) in [
            (-60.0, C_SUCCESS),
            (-12.1, C_SUCCESS),
            (-12.0, C_WARN),
            (-6.0, C_WARN),
            (-3.1, C_WARN),
            (-3.0, C_ERROR),
            (0.0, C_ERROR),
        ] {
            assert_eq!(meter_color(dbfs), color, "{dbfs} dBFS");
        }
    }

    // ── build_ruler ───────────────────────────────────────────────────────────

    /// Each label is centred on its level, except the two at the edges: "0" at
    /// the right one used to be dropped.
    #[test]
    fn build_ruler_places_its_labels_and_never_overflows() {
        assert_eq!(build_ruler(40), "-60    -48     -36     -24     -12     0");
        for width in [0, 1, 2, 3, 5, 10, 20, 80, 120, 200] {
            let ruler = build_ruler(width);
            assert_eq!(ruler.chars().count(), width, "{ruler:?}");
            if width >= 20 {
                assert!(ruler.starts_with("-60"), "{ruler:?}");
                assert!(ruler.ends_with(" 0"), "{ruler:?}");
            }
        }
    }

    /// Focused LED cycle rows keep their `[ value ]` in white `C_TEXT` — the
    /// thick lime border and title from `card_block()` already mark focus.
    #[test]
    fn focused_led_cycle_rows_keep_values_white() {
        use ratatui::{Terminal, backend::TestBackend};

        let cases = [
            (DeviceModel::Mv7Plus, Focus::LedBehavior, "[ Live ]"),
            (DeviceModel::Mv7Plus, Focus::LedBrightness, "[ High ]"),
            (DeviceModel::Mv7Plus, Focus::LedTheme, "[ Default ]"),
        ];
        for (model, focus, value) in cases {
            let app = App {
                device_model: model,
                active_tab: Tab::Led,
                focus,
                ..App::default()
            };
            let mut terminal = Terminal::new(TestBackend::new(120, 40)).expect("terminal");
            terminal
                .draw(|f| {
                    draw(f, &app);
                })
                .expect("draw");
            let buffer = terminal.backend().buffer();
            let text = buffer_text(buffer);
            let (row_idx, col_idx) = text
                .lines()
                .enumerate()
                .find_map(|(y, line)| {
                    line.find(value)
                        .map(|byte| (y as u16, line[..byte].chars().count() as u16))
                })
                .unwrap_or_else(|| panic!("{model:?} {focus:?}: {value:?} missing\n{text}"));
            for offset in 0..value.chars().count() as u16 {
                let cell = &buffer[(col_idx + offset, row_idx)];
                assert_eq!(
                    cell.fg, C_TEXT,
                    "{model:?} {focus:?}: {value:?} cell {offset} should be C_TEXT"
                );
                assert!(
                    cell.modifier.contains(Modifier::BOLD),
                    "{model:?} {focus:?}: {value:?} cell {offset} should stay bold"
                );
            }
            // The focused row's left border is thick lime (`C_FOCUS`).
            let border = &buffer[(1, row_idx)];
            assert_eq!(border.symbol(), "┃", "{model:?} {focus:?} thick border");
            assert_eq!(border.fg, C_FOCUS, "{model:?} {focus:?} focus border");
        }
    }
}
