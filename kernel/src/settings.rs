//! The settings menu, opened with the Windows key.
//!
//! A window on top of whatever is on screen, with one line per setting:
//! Up/Down choose a line, Left/Right (or Enter) change it, and the bar shows
//! the result straight away. Esc saves everything to /sysapps/kkos.conf, closes
//! the window and puts the screen back exactly as it was.
//!
//!        ╔══════════════════ Settings ══════════════════╗
//!        ║  Clock                                       ║
//!        ║    Format             < 24 hours >           ║
//!        ║    Seconds            < shown >              ║
//!        ║    ...                                       ║
//!        ║  ↑↓ choose   ←→ change   Esc save and close  ║
//!        ╚══════════════════════════════════════════════╝
//!
//! To add a setting: a field in config::Settings (+ load/save there), a
//! variant in `Item`, a line in `ROWS`, and a case in `value` and `change`.

use crate::bar;
use crate::config::{self, MAX_UTC_OFFSET, MIN_UTC_OFFSET, Settings};
use crate::fs::FileSystem;
use crate::keyboard::{self, Key, Layout};
use crate::vga::{self, Color};
use alloc::format;
use alloc::string::String;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Item {
    ClockFormat,
    Seconds,
    Date,
    TimeZone,
    SummerTime,
    ShowLayout,
    ShowCaps,
    ShowMemory,
    ShowUptime,
    KeyboardLayout,
}

enum Row {
    Header(&'static str),
    Setting(Item, &'static str),
    Blank,
}

const ROWS: &[Row] = &[
    Row::Header("Clock"),
    Row::Setting(Item::ClockFormat, "Format"),
    Row::Setting(Item::Seconds, "Seconds"),
    Row::Setting(Item::Date, "Date"),
    Row::Setting(Item::TimeZone, "Time zone"),
    Row::Setting(Item::SummerTime, "Summer time"),
    Row::Blank,
    Row::Header("Bar"),
    Row::Setting(Item::ShowLayout, "Keyboard layout"),
    Row::Setting(Item::ShowCaps, "Caps Lock"),
    Row::Setting(Item::ShowMemory, "Memory"),
    Row::Setting(Item::ShowUptime, "Uptime"),
    Row::Blank,
    Row::Header("Keyboard"),
    Row::Setting(Item::KeyboardLayout, "Layout"),
];

// Window layout
const WINDOW_WIDTH: usize = 52;
const INNER_WIDTH: usize = WINDOW_WIDTH - 2;
/// border + empty line + the rows + empty line + help line + border
const WINDOW_HEIGHT: usize = ROWS.len() + 5;
const LABEL_COLUMN: usize = 4;
const VALUE_COLUMN: usize = 22;
const TITLE: &[u8] = b" Settings ";
/// \x18\x19 = up/down arrows, \x1b\x1a = left/right arrows in the VGA font
const HELP: &[u8] = b"\x18\x19 choose   \x1b\x1a change   Esc save and close";

// Box-drawing characters of the VGA font (code page 437).
const TOP_LEFT: u8 = 0xc9; //     ╔
const TOP_RIGHT: u8 = 0xbb; //    ╗
const BOTTOM_LEFT: u8 = 0xc8; //  ╚
const BOTTOM_RIGHT: u8 = 0xbc; // ╝
const HORIZONTAL: u8 = 0xcd; //   ═
const VERTICAL: u8 = 0xba; //     ║

/// Open the menu and stay in it until Esc is pressed. `fs` is where the
/// settings get saved.
pub fn open(fs: &mut FileSystem) {
    let saved = vga::save();
    vga::show_cursor(false);

    let mut selected = next_setting(0, true).unwrap_or(0);
    loop {
        draw_window(selected);
        match keyboard::wait_key() {
            Key::Up => selected = next_setting(selected, false).unwrap_or(selected),
            Key::Down => selected = next_setting(selected + 1, true).unwrap_or(selected),
            Key::Left => change(selected, false),
            Key::Right | Key::Enter | Key::Char(' ') => change(selected, true),
            Key::Escape => break,
            _ => {}
        }
    }

    config::save(fs);
    vga::restore(&saved);
    bar::refresh(); // the saved screen has the old bar in it
    vga::show_cursor(true);
}

/// The nearest row that is a setting, searching forwards from `from`
/// (inclusive) or backwards from just before it.
fn next_setting(from: usize, forwards: bool) -> Option<usize> {
    let is_setting = |i: &usize| matches!(ROWS[*i], Row::Setting(..));
    if forwards {
        (from..ROWS.len()).find(is_setting)
    } else {
        (0..from).rev().find(is_setting)
    }
}

/// Change the setting on row `row` one step forwards or backwards.
fn change(row: usize, forwards: bool) {
    let Row::Setting(item, _) = ROWS[row] else { return };
    let mut s = config::get();
    match item {
        Item::ClockFormat => s.clock_24h = !s.clock_24h,
        Item::Seconds => s.clock_seconds = !s.clock_seconds,
        Item::Date => s.clock_date = !s.clock_date,
        Item::TimeZone => {
            s.utc_offset = if forwards {
                (s.utc_offset + 1).min(MAX_UTC_OFFSET)
            } else {
                (s.utc_offset - 1).max(MIN_UTC_OFFSET)
            }
        }
        Item::SummerTime => s.summer_time_eu = !s.summer_time_eu,
        Item::ShowLayout => s.show_layout = !s.show_layout,
        Item::ShowCaps => s.show_caps = !s.show_caps,
        Item::ShowMemory => s.show_memory = !s.show_memory,
        Item::ShowUptime => s.show_uptime = !s.show_uptime,
        Item::KeyboardLayout => keyboard::set_layout(match keyboard::layout() {
            Layout::Us => Layout::BelgianAzerty,
            Layout::BelgianAzerty => Layout::Us,
        }),
    }
    config::set(s);
    bar::refresh(); // show the change straight away
}

/// The text shown for a setting's current value.
fn value(item: Item, s: &Settings) -> String {
    let shown = |on: bool| String::from(if on { "shown" } else { "hidden" });
    match item {
        Item::ClockFormat => String::from(if s.clock_24h { "24 hours" } else { "12 hours (AM/PM)" }),
        Item::Seconds => shown(s.clock_seconds),
        Item::Date => shown(s.clock_date),
        Item::TimeZone => format!("UTC{:+}", s.utc_offset),
        Item::SummerTime => String::from(if s.summer_time_eu { "EU rules" } else { "off" }),
        Item::ShowLayout => shown(s.show_layout),
        Item::ShowCaps => shown(s.show_caps),
        Item::ShowMemory => shown(s.show_memory),
        Item::ShowUptime => shown(s.show_uptime),
        Item::KeyboardLayout => String::from(match keyboard::layout() {
            Layout::Us => "US QWERTY",
            Layout::BelgianAzerty => "Belgian AZERTY",
        }),
    }
}

fn draw_window(selected: usize) {
    // centred in the area below the bar
    let top = 1 + (vga::HEIGHT - 1 - WINDOW_HEIGHT) / 2;
    let left = (vga::WIDTH - WINDOW_WIDTH) / 2;
    let (fg, bg) = (bar::FOREGROUND, bar::BACKGROUND);
    let settings = config::get();

    // shadow: one row below and two columns to the right, in dark grey
    for row in top + 1..=top + WINDOW_HEIGHT {
        vga::draw_at(row, left + WINDOW_WIDTH, b"  ", Color::Black, Color::DarkGray);
    }
    vga::draw_at(top + WINDOW_HEIGHT, left + 2, &[b' '; WINDOW_WIDTH], Color::Black, Color::DarkGray);

    // frame
    let mut border = [HORIZONTAL; WINDOW_WIDTH];
    border[0] = TOP_LEFT;
    border[WINDOW_WIDTH - 1] = TOP_RIGHT;
    vga::draw_at(top, left, &border, fg, bg);
    border[0] = BOTTOM_LEFT;
    border[WINDOW_WIDTH - 1] = BOTTOM_RIGHT;
    vga::draw_at(top + WINDOW_HEIGHT - 1, left, &border, fg, bg);
    for row in top + 1..top + WINDOW_HEIGHT - 1 {
        vga::draw_at(row, left, &[VERTICAL], fg, bg);
        vga::draw_at(row, left + WINDOW_WIDTH - 1, &[VERTICAL], fg, bg);
        vga::draw_at(row, left + 1, &[b' '; INNER_WIDTH], fg, bg);
    }
    vga::draw_at(top, left + (WINDOW_WIDTH - TITLE.len()) / 2, TITLE, Color::Yellow, bg);

    // one line per row of ROWS
    for (i, row) in ROWS.iter().enumerate() {
        let y = top + 2 + i;
        match row {
            Row::Header(text) => vga::draw_at(y, left + 3, text.as_bytes(), Color::Yellow, bg),
            Row::Setting(item, label) => {
                let mut line = [b' '; INNER_WIDTH];
                line[LABEL_COLUMN - 1..LABEL_COLUMN - 1 + label.len()].copy_from_slice(label.as_bytes());
                let value = format!("< {} >", value(*item, &settings));
                let end = (VALUE_COLUMN + value.len()).min(INNER_WIDTH);
                line[VALUE_COLUMN..end].copy_from_slice(&value.as_bytes()[..end - VALUE_COLUMN]);
                let (line_fg, line_bg) = if i == selected { (Color::Black, Color::LightGray) } else { (fg, bg) };
                vga::draw_at(y, left + 1, &line, line_fg, line_bg);
            }
            Row::Blank => {}
        }
    }

    vga::draw_at(top + WINDOW_HEIGHT - 2, left + (WINDOW_WIDTH - HELP.len()) / 2, HELP, Color::LightCyan, bg);
}