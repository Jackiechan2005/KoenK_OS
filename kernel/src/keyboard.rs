//! PS/2 keyboard, read by polling (no interrupts needed yet).
//!
//! The keyboard controller has two ports:
//!   0x64 (read)   status:  bit 0 = a byte is waiting
//!                          bit 1 = controller busy (can't take a command yet)
//!                          bit 5 = the waiting byte came from the mouse
//!   0x64 (write)  command: e.g. 0xFE = pulse the CPU reset line (reboot)
//!   0x60 (read)   data:    the waiting byte, a "scancode"
//!
//! The BIOS and GRUB leave the keyboard sending "scancode set 1":
//! pressing a key sends its code, releasing it sends code + 0x80.
//! Some keys (arrows, right Alt, the Windows keys) send 0xE0 first.
//!
//! A scancode says *which physical key* was pressed, not which character is
//! printed on it. Turning keys into characters is the job of the keyboard
//! layout (the tables at the bottom): the same key gives 'q' on a US
//! keyboard and 'a' on a Belgian AZERTY one.
//!
//! USB keyboards on real PCs usually work too, because the BIOS pretends
//! they are PS/2 keyboards ("legacy USB support").

use crate::port::{inb, outb};
use crate::spinlock::SpinLock;
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

const DATA: u16 = 0x60;
const STATUS: u16 = 0x64;
const COMMAND: u16 = 0x64;

#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Backspace,
    Escape,
    Up,
    Down,
    Left,
    Right,
    /// the Windows key (left or right), also called "Super"
    Super,
    Other,
}

#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    Us = 0,
    BelgianAzerty = 1,
}

// Keyboard state that has to survive between key presses.
static LAYOUT: AtomicU8 = AtomicU8::new(Layout::Us as u8);
static LEFT_SHIFT: AtomicBool = AtomicBool::new(false);
static RIGHT_SHIFT: AtomicBool = AtomicBool::new(false);
static ALT_GR: AtomicBool = AtomicBool::new(false);
static CAPS_LOCK: AtomicBool = AtomicBool::new(false);

pub fn set_layout(layout: Layout) {
    LAYOUT.store(layout as u8, Ordering::Relaxed);
}

pub fn layout() -> Layout {
    match LAYOUT.load(Ordering::Relaxed) {
        1 => Layout::BelgianAzerty,
        _ => Layout::Us,
    }
}

/// Is Caps Lock on?
pub fn caps_lock() -> bool {
    CAPS_LOCK.load(Ordering::Relaxed)
}

/// A function to call regularly while `wait_key` is waiting for a key, e.g.
/// to keep the clock in the bar ticking. There are no timer interrupts yet,
/// so this waiting loop is the only place where time passes visibly.
static IDLE_HOOK: SpinLock<Option<fn()>> = SpinLock::new(None);

/// How many times the keyboard is checked between calls to the idle hook.
const POLLS_PER_IDLE_CALL: u32 = 2048;

pub fn set_idle_hook(hook: fn()) {
    *IDLE_HOOK.lock() = Some(hook);
}

fn run_idle_hook() {
    let hook = *IDLE_HOOK.lock();
    if let Some(hook) = hook {
        hook();
    }
}

/// Throw away anything already waiting, such as the Enter key the user
/// pressed in the GRUB menu.
pub fn flush() {
    // SAFETY: standard keyboard controller ports.
    unsafe {
        while inb(STATUS) & 0x01 != 0 {
            inb(DATA);
        }
    }
}

/// Wait for the next key press and return it.
pub fn wait_key() -> Key {
    let mut extended = false;
    let mut polls: u32 = 0;
    loop {
        // SAFETY: standard keyboard controller ports.
        let (status, code) = unsafe {
            let status = inb(STATUS);
            if status & 0x01 == 0 {
                polls += 1;
                if polls == POLLS_PER_IDLE_CALL {
                    polls = 0;
                    run_idle_hook();
                }
                core::hint::spin_loop();
                continue;
            }
            (status, inb(DATA))
        };
        if status & 0x20 != 0 {
            continue; // mouse data
        }
        if code == 0xe0 {
            extended = true;
            continue;
        }
        let was_extended = core::mem::replace(&mut extended, false);
        let released = code & 0x80 != 0;
        let key = code & 0x7f;

        if was_extended {
            match key {
                0x38 => ALT_GR.store(!released, Ordering::Relaxed), // right Alt
                0x1c if !released => return Key::Enter,          // Enter on the number pad
                0x48 if !released => return Key::Up,
                0x50 if !released => return Key::Down,
                0x4b if !released => return Key::Left,
                0x4d if !released => return Key::Right,
                0x5b | 0x5c if !released => return Key::Super, // left / right Windows key
                _ => {}
            }
            continue;
        }

        // Modifier keys only change the state.
        match key {
            0x2a => {
                LEFT_SHIFT.store(!released, Ordering::Relaxed);
                continue;
            }
            0x36 => {
                RIGHT_SHIFT.store(!released, Ordering::Relaxed);
                continue;
            }
            0x3a => {
                if !released {
                    CAPS_LOCK.fetch_xor(true, Ordering::Relaxed);
                }
                continue;
            }
            _ => {}
        }
        if released {
            continue; // we only care about presses
        }

        return match key {
            0x01 => Key::Escape,
            0x0e => Key::Backspace,
            0x1c => Key::Enter,
            0x39 => Key::Char(' '),
            _ => translate(key).map(Key::Char).unwrap_or(Key::Other),
        };
    }
}

/// Physical key (scancode) -> character, using the current layout and the
/// state of Shift, Caps Lock and AltGr.
fn translate(code: u8) -> Option<char> {
    let shift = LEFT_SHIFT.load(Ordering::Relaxed) || RIGHT_SHIFT.load(Ordering::Relaxed);
    let alt_gr = ALT_GR.load(Ordering::Relaxed);
    let (rows, has_alt_gr) = match layout() {
        Layout::Us => (US, false),
        Layout::BelgianAzerty => (BELGIAN_AZERTY, true),
    };

    let row = rows
        .iter()
        .find(|row| code >= row.first && ((code - row.first) as usize) < row.normal.len())?;
    let i = (code - row.first) as usize;
    let byte = if alt_gr && has_alt_gr {
        row.alt_gr.get(i).copied().unwrap_or(0)
    } else if shift {
        row.shift[i]
    } else {
        row.normal[i]
    };
    if byte == 0 {
        return None; // nothing (or not plain ASCII) on this key
    }

    let c = byte as char;
    // Caps Lock flips upper/lower case for letters only.
    Some(if CAPS_LOCK.load(Ordering::Relaxed) && c.is_ascii_alphabetic() {
        if c.is_ascii_lowercase() { c.to_ascii_uppercase() } else { c.to_ascii_lowercase() }
    } else {
        c
    })
}

/// One row of keys: consecutive scancodes starting at `first`.
/// A 0 byte means "no ASCII character" (for example é, ç or µ, which
/// the VGA font and our filenames don't support yet).
struct Row {
    first: u8,
    normal: &'static [u8],
    shift: &'static [u8],
    alt_gr: &'static [u8],
}

/// US QWERTY.
const US: &[Row] = &[
    Row { first: 0x02, normal: b"1234567890-=", shift: b"!@#$%^&*()_+", alt_gr: b"" },
    Row { first: 0x10, normal: b"qwertyuiop[]", shift: b"QWERTYUIOP{}", alt_gr: b"" },
    Row { first: 0x1e, normal: b"asdfghjkl;'`", shift: b"ASDFGHJKL:\"~", alt_gr: b"" },
    Row { first: 0x2b, normal: b"\\zxcvbnm,./", shift: b"|ZXCVBNM<>?", alt_gr: b"" },
];

/// Belgian AZERTY. Digits need Shift; '/' is Shift + the ':' key, '.' is
/// Shift + the ';' key.
const BELGIAN_AZERTY: &[Row] = &[
    Row { first: 0x02, normal: b"&\0\"'(\0\0!\0\0)-", shift: b"1234567890\0_", alt_gr: b"|@#\0\0^\0\0{}\0\0" },
    Row { first: 0x10, normal: b"azertyuiop^$", shift: b"AZERTYUIOP\0*", alt_gr: b"\0\0\0\0\0\0\0\0\0\0[]" },
    Row { first: 0x1e, normal: b"qsdfghjklm\0\0", shift: b"QSDFGHJKLM%\0", alt_gr: b"" },
    Row { first: 0x2b, normal: b"\0wxcvbn,;:=", shift: b"\0WXCVBN?./+", alt_gr: b"`\0\0\0\0\0\0\0\0\0~" },
    Row { first: 0x56, normal: b"<", shift: b">", alt_gr: b"\\" },
];

/// Restart the computer by asking the keyboard controller to pulse the CPU
/// reset line (an old PC trick that still works almost everywhere).
pub fn reboot() -> ! {
    // SAFETY: 0xFE on the command port only resets the machine.
    unsafe {
        for _ in 0..100_000 {
            if inb(STATUS) & 0x02 == 0 {
                break; // controller is ready for a command
            }
        }
        outb(COMMAND, 0xfe);
    }
    crate::hlt_loop()
}
