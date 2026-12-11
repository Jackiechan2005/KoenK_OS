//! The settings menu, opened with the Windows key.
//!
//! It draws a window on top of whatever is on screen, waits for Esc, then
//! puts the screen back exactly as it was (including a half-typed command).
//! For now it only says how to close it; later it will let you choose what
//! the bar shows.

use crate::bar;
use crate::keyboard::{self, Key};
use crate::vga::{self, Color};

const WINDOW_WIDTH: usize = 44;
const WINDOW_HEIGHT: usize = 9;
const TITLE: &[u8] = b" Settings ";
const EXIT_BUTTON: &[u8] = b" Press Esc to exit ";

// Box-drawing characters of the VGA font (code page 437).
const TOP_LEFT: u8 = 0xc9; //     ╔
const TOP_RIGHT: u8 = 0xbb; //    ╗
const BOTTOM_LEFT: u8 = 0xc8; //  ╚
const BOTTOM_RIGHT: u8 = 0xbc; // ╝
const HORIZONTAL: u8 = 0xcd; //   ═
const VERTICAL: u8 = 0xba; //     ║

/// Open the menu and stay in it until Esc is pressed.
pub fn open() {
    let saved = vga::save();
    vga::show_cursor(false);
    draw_window();

    while keyboard::wait_key() != Key::Escape {}

    vga::restore(&saved);
    vga::show_cursor(true);
}

fn draw_window() {
    // centred in the area below the bar
    let top = 1 + (vga::HEIGHT - 1 - WINDOW_HEIGHT) / 2;
    let left = (vga::WIDTH - WINDOW_WIDTH) / 2;
    let fg = bar::FOREGROUND;
    let bg = bar::BACKGROUND;

    // shadow: one row below and two columns to the right, in dark grey
    for row in top + 1..=top + WINDOW_HEIGHT {
        vga::draw_at(row, left + WINDOW_WIDTH, b"  ", Color::Black, Color::DarkGray);
    }
    vga::draw_at(top + WINDOW_HEIGHT, left + 2, &[b' '; WINDOW_WIDTH], Color::Black, Color::DarkGray);

    // frame and empty inside
    for row in 0..WINDOW_HEIGHT {
        let mut line = [b' '; WINDOW_WIDTH];
        let (first, middle, last) = match row {
            0 => (TOP_LEFT, HORIZONTAL, TOP_RIGHT),
            r if r == WINDOW_HEIGHT - 1 => (BOTTOM_LEFT, HORIZONTAL, BOTTOM_RIGHT),
            _ => (VERTICAL, b' ', VERTICAL),
        };
        line.fill(middle);
        line[0] = first;
        line[WINDOW_WIDTH - 1] = last;
        vga::draw_at(top + row, left, &line, fg, bg);
    }

    // title in the top border, the "button" in the middle
    vga::draw_at(top, left + (WINDOW_WIDTH - TITLE.len()) / 2, TITLE, Color::Yellow, bg);
    vga::draw_at(
        top + WINDOW_HEIGHT / 2,
        left + (WINDOW_WIDTH - EXIT_BUTTON.len()) / 2,
        EXIT_BUTTON,
        Color::Black,
        Color::LightGray,
    );
}
