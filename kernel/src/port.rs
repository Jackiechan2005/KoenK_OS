//! x86 I/O ports: a separate address space for talking to old-style hardware
//! (serial ports, the keyboard controller, the VGA cursor, ...).

use core::arch::asm;

/// Write one byte to an I/O port.
///
/// # Safety
/// Writing to the wrong port can make hardware misbehave.
pub unsafe fn outb(port: u16, value: u8) {
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags));
    }
}

/// Write a 16-bit word to an I/O port (used for the ATA data register).
///
/// # Safety
/// Writing to the wrong port can make hardware misbehave.
pub unsafe fn outw(port: u16, value: u16) {
    unsafe {
        asm!("out dx, ax", in("dx") port, in("ax") value, options(nomem, nostack, preserves_flags));
    }
}

/// Read a 16-bit word from an I/O port (used for the ATA data register).
///
/// # Safety
/// Reading some ports changes hardware state.
pub unsafe fn inw(port: u16) -> u16 {
    let value: u16;
    unsafe {
        asm!("in ax, dx", out("ax") value, in("dx") port, options(nomem, nostack, preserves_flags));
    }
    value
}

/// Read one byte from an I/O port.
///
/// # Safety
/// Reading some ports changes hardware state.
pub unsafe fn inb(port: u16) -> u8 {
    let value: u8;
    unsafe {
        asm!("in al, dx", out("al") value, in("dx") port, options(nomem, nostack, preserves_flags));
    }
    value
}
