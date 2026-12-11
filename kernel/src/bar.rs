//! The bar: a blue strip along the top of the screen that stays put while
//! the shell prints, scrolls and clears below it (vga.rs keeps the top row
//! reserved for it).
//!
//!   [ left text                  CAPS │ BE │ mem 412K/8M │ up 0:03:12 │ 10-12-2026 14:07:33 ]
//!
//! The left side is free text (later: the list of open shells). The right
//! side shows the status items switched on in the settings (config.rs).
//!
//! There are no timer interrupts yet, so the bar can't wake itself up every
//! second. Instead the keyboard calls `tick` regularly while it waits for a
//! key, and `tick` redraws the bar whenever the second (or the keyboard
//! state) has changed.

use crate::clock;
use crate::config::{self, Settings};
use crate::heap;
use crate::keyboard::{self, Layout};
use crate::spinlock::SpinLock;
use crate::vga::{self, Color, WIDTH};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;
use core::sync::atomic::{AtomicU32, Ordering};

pub const FOREGROUND: Color = Color::White;
pub const BACKGROUND: Color = Color::Blue;

/// Between the items: " │ " (0xB3 is the thin vertical line in the VGA font).
const SEPARATOR: &[u8] = b" \xb3 ";

static LEFT: SpinLock<String> = SpinLock::new(String::new());

/// Second + Caps Lock + layout at the last redraw, so `tick` only redraws
/// when something visible changed.
static LAST_STATE: AtomicU32 = AtomicU32::new(u32::MAX);

/// Reserve the top row of the screen, start the uptime and the clock.
pub fn init() {
    vga::reserve_top_rows(1);
    clock::init();
    refresh();
    keyboard::set_idle_hook(tick);
}

/// Set the text on the left side of the bar.
#[allow(dead_code)]
pub fn set_left(text: &str) {
    *LEFT.lock() = String::from(text);
    refresh();
}

/// Called by the keyboard while it waits: redraw if the second or the
/// keyboard state changed since the last redraw.
fn tick() {
    let state = clock::rtc_second_raw() as u32
        | (keyboard::caps_lock() as u32) << 8
        | (keyboard::layout() as u32) << 9;
    if LAST_STATE.swap(state, Ordering::Relaxed) != state {
        refresh();
    }
}

/// Redraw the whole bar now.
pub fn refresh() {
    let settings = config::get();

    let mut items: Vec<String> = Vec::new();
    if settings.show_caps && keyboard::caps_lock() {
        items.push(String::from("CAPS"));
    }
    if settings.show_layout {
        items.push(String::from(match keyboard::layout() {
            Layout::Us => "US",
            Layout::BelgianAzerty => "BE",
        }));
    }
    if settings.show_memory {
        let used = heap::HEAP_SIZE - heap::free_bytes();
        let mut text = String::new();
        let _ = write!(text, "mem {}K/{}M", used / 1024, heap::HEAP_SIZE / (1024 * 1024));
        items.push(text);
    }
    if settings.show_uptime {
        items.push(uptime_text(clock::uptime_seconds()));
    }
    items.push(clock_text(&settings));

    // right side: the items with separators between them
    let mut right: Vec<u8> = Vec::new();
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            right.extend_from_slice(SEPARATOR);
        }
        right.extend_from_slice(item.as_bytes());
    }

    let mut line = [b' '; WIDTH];
    let right = &right[right.len().saturating_sub(WIDTH - 2)..];
    let right_start = WIDTH - 1 - right.len();
    line[right_start..WIDTH - 1].copy_from_slice(right);

    // left side, cut off where the right side begins
    let left = LEFT.lock();
    let room = right_start.saturating_sub(2);
    let left = &left.as_bytes()[..left.len().min(room)];
    line[1..1 + left.len()].copy_from_slice(left);

    vga::draw_row(0, &line, FOREGROUND, BACKGROUND);
}

/// "up 0:03:12", or "up 2d 3:04:05" after a day.
fn uptime_text(seconds: u64) -> String {
    let (days, hours) = (seconds / 86_400, seconds / 3600 % 24);
    let (minutes, seconds) = (seconds / 60 % 60, seconds % 60);
    let mut text = String::from("up ");
    if days > 0 {
        let _ = write!(text, "{days}d ");
    }
    let _ = write!(text, "{hours}:{minutes:02}:{seconds:02}");
    text
}

/// "10-12-2026 14:07:33", following the clock settings.
fn clock_text(s: &Settings) -> String {
    let t = clock::local_time(s.utc_offset, s.summer_time_eu);
    let mut text = String::new();
    if s.clock_date {
        let _ = write!(text, "{:02}-{:02}-{} ", t.day, t.month, t.year);
    }
    if s.clock_24h {
        let _ = write!(text, "{:02}:{:02}", t.hour, t.minute);
    } else {
        let hour = match t.hour % 12 {
            0 => 12,
            h => h,
        };
        let _ = write!(text, "{}:{:02}", hour, t.minute);
    }
    if s.clock_seconds {
        let _ = write!(text, ":{:02}", t.second);
    }
    if !s.clock_24h {
        text.push_str(if t.hour < 12 { " AM" } else { " PM" });
    }
    text
}
