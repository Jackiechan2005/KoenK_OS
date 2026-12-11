//! VGA text mode: an 80x25 grid of characters at physical address 0xB8000.
//!
//! Each cell is two bytes: the ASCII character, then a colour byte
//! (high 4 bits = background, low 4 bits = foreground). Writing to that memory
//! makes the character appear on screen straight away.
//!
//! The top rows can be reserved (see `reserve_top_rows`) for something that
//! must stay put, like the bar: printing, scrolling and clearing then only
//! use the rows below it.
//!
//! Note: this only exists on BIOS boots. Under UEFI there is no text mode and
//! you'd ask GRUB for a pixel framebuffer instead (a later step).

use crate::port::{inb, outb};
use crate::spinlock::SpinLock;
use core::fmt;

const BUFFER_ADDR: usize = 0xb8000;
pub const WIDTH: usize = 80;
pub const HEIGHT: usize = 25;

#[allow(dead_code)]
#[derive(Clone, Copy)]
#[repr(u8)]
pub enum Color {
    Black = 0,
    Blue = 1,
    Green = 2,
    Cyan = 3,
    Red = 4,
    Magenta = 5,
    Brown = 6,
    LightGray = 7,
    DarkGray = 8,
    LightBlue = 9,
    LightGreen = 10,
    LightCyan = 11,
    LightRed = 12,
    Pink = 13,
    Yellow = 14,
    White = 15,
}

fn color_byte(fg: Color, bg: Color) -> u8 {
    (bg as u8) << 4 | fg as u8
}

pub struct Writer {
    row: usize,
    col: usize,
    color: u8,
    /// first row the writer may use; the rows above it are reserved
    top: usize,
}

/// The one and only screen writer. Use `println!` rather than this directly.
pub static WRITER: SpinLock<Writer> = SpinLock::new(Writer {
    row: 0,
    col: 0,
    color: 0x07, // light gray on black
    top: 0,
});

impl Writer {
    fn cell(row: usize, col: usize) -> *mut u16 {
        (BUFFER_ADDR as *mut u16).wrapping_add(row * WIDTH + col)
    }

    fn put(&self, row: usize, col: usize, byte: u8) {
        let value = (self.color as u16) << 8 | byte as u16;
        // SAFETY: row < HEIGHT and col < WIDTH, so this stays inside the VGA buffer.
        // `volatile` stops the compiler optimising away writes it thinks are unused.
        unsafe { Self::cell(row, col).write_volatile(value) };
    }

    pub fn set_color(&mut self, fg: Color, bg: Color) {
        self.color = color_byte(fg, bg);
    }

    pub fn write_byte(&mut self, byte: u8) {
        match byte {
            b'\n' => self.new_line(),
            byte => {
                if self.col >= WIDTH {
                    self.new_line();
                }
                self.put(self.row, self.col, byte);
                self.col += 1;
            }
        }
        self.move_cursor();
    }

    /// Step back one character (to the end of the previous line if needed)
    /// and blank it. Used for the Backspace key.
    pub fn backspace(&mut self) {
        if self.col > 0 {
            self.col -= 1;
        } else if self.row > self.top {
            self.row -= 1;
            self.col = WIDTH - 1;
        }
        self.put(self.row, self.col, b' ');
        self.move_cursor();
    }

    fn new_line(&mut self) {
        self.col = 0;
        if self.row + 1 < HEIGHT {
            self.row += 1;
        } else {
            self.scroll_up();
        }
    }

    /// Move every line below the reserved rows up by one and clear the
    /// bottom line. The reserved rows don't move.
    fn scroll_up(&mut self) {
        for row in self.top + 1..HEIGHT {
            for col in 0..WIDTH {
                // SAFETY: both cells are inside the VGA buffer.
                unsafe {
                    let value = Self::cell(row, col).read_volatile();
                    Self::cell(row - 1, col).write_volatile(value);
                }
            }
        }
        for col in 0..WIDTH {
            self.put(HEIGHT - 1, col, b' ');
        }
    }

    /// Blank everything below the reserved rows and go to its top left.
    pub fn clear(&mut self) {
        for row in self.top..HEIGHT {
            for col in 0..WIDTH {
                self.put(row, col, b' ');
            }
        }
        self.row = self.top;
        self.col = 0;
        self.move_cursor();
    }

    /// Move the blinking hardware cursor to where the next character will go.
    fn move_cursor(&self) {
        let pos = (self.row * WIDTH + self.col.min(WIDTH - 1)) as u16;
        // SAFETY: 0x3D4/0x3D5 are the standard VGA cursor registers.
        unsafe {
            outb(0x3d4, 0x0f); // cursor position, low byte
            outb(0x3d5, (pos & 0xff) as u8);
            outb(0x3d4, 0x0e); // cursor position, high byte
            outb(0x3d5, (pos >> 8) as u8);
        }
    }
}

impl fmt::Write for Writer {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for byte in s.bytes() {
            match byte {
                // printable ASCII and newline
                0x20..=0x7e | b'\n' => self.write_byte(byte),
                // backspace character
                0x08 => self.backspace(),
                // anything else (e.g. UTF-8) has no VGA character: show a block
                _ => self.write_byte(0xfe),
            }
        }
        Ok(())
    }
}

pub fn clear_screen() {
    WRITER.lock().clear();
}

pub fn set_color(fg: Color, bg: Color) {
    WRITER.lock().set_color(fg, bg);
}

// ---------------------------------------------------------------------------
// Reserved rows and drawing outside the normal text flow
// ---------------------------------------------------------------------------

/// Keep the top `rows` rows for something else (the bar). Printing,
/// scrolling and clearing only use the rows below them from now on.
pub fn reserve_top_rows(rows: usize) {
    let mut writer = WRITER.lock();
    writer.top = rows.min(HEIGHT - 1);
    if writer.row < writer.top {
        writer.row = writer.top;
        writer.col = 0;
    }
    writer.move_cursor();
}

/// How many rows are left for normal text.
pub fn text_rows() -> usize {
    HEIGHT - WRITER.lock().top
}

/// Write `bytes` at (row, col) in the given colours, without moving the
/// cursor. Bytes are written as-is, so the VGA font's box-drawing and other
/// special characters (code page 437) can be used. Anything past the right
/// edge is cut off.
pub fn draw_at(row: usize, col: usize, bytes: &[u8], fg: Color, bg: Color) {
    if row >= HEIGHT || col >= WIDTH {
        return;
    }
    let _writer = WRITER.lock(); // nobody else may print while we draw
    let color = color_byte(fg, bg) as u16;
    for (i, &byte) in bytes.iter().take(WIDTH - col).enumerate() {
        // SAFETY: row < HEIGHT and col + i < WIDTH.
        unsafe { Writer::cell(row, col + i).write_volatile(color << 8 | byte as u16) };
    }
}

/// Fill a whole row: `bytes` from column 0, then spaces to the right edge.
pub fn draw_row(row: usize, bytes: &[u8], fg: Color, bg: Color) {
    let mut line = [b' '; WIDTH];
    let n = bytes.len().min(WIDTH);
    line[..n].copy_from_slice(&bytes[..n]);
    draw_at(row, 0, &line, fg, bg);
}

/// Everything on screen plus the writer's position, so it can be put back
/// exactly as it was (used by the settings menu, later by virtual consoles).
pub struct Snapshot {
    cells: [u16; WIDTH * HEIGHT],
    row: usize,
    col: usize,
    color: u8,
}

pub fn save() -> Snapshot {
    let writer = WRITER.lock();
    let mut cells = [0u16; WIDTH * HEIGHT];
    for (i, cell) in cells.iter_mut().enumerate() {
        // SAFETY: i < WIDTH * HEIGHT, inside the VGA buffer.
        *cell = unsafe { Writer::cell(0, 0).add(i).read_volatile() };
    }
    Snapshot {
        cells,
        row: writer.row,
        col: writer.col,
        color: writer.color,
    }
}

pub fn restore(snapshot: &Snapshot) {
    let mut writer = WRITER.lock();
    for (i, &cell) in snapshot.cells.iter().enumerate() {
        // SAFETY: i < WIDTH * HEIGHT, inside the VGA buffer.
        unsafe { Writer::cell(0, 0).add(i).write_volatile(cell) };
    }
    writer.row = snapshot.row;
    writer.col = snapshot.col;
    writer.color = snapshot.color;
    writer.move_cursor();
}

/// Show or hide the blinking hardware cursor.
pub fn show_cursor(visible: bool) {
    // SAFETY: VGA register 0x0A ("cursor start"): bit 5 switches the cursor off.
    unsafe {
        outb(0x3d4, 0x0a);
        let start = inb(0x3d5);
        outb(0x3d5, if visible { start & !0x20 } else { start | 0x20 });
    }
}
