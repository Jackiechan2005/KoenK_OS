//! Serial port (COM1) driver.
//!
//! QEMU can forward the serial port to your terminal (`-serial stdio`), which
//! is the easiest way to get debug output out of a kernel. On real hardware
//! you'd connect a serial cable instead.

use crate::port::{inb, outb};
use crate::spinlock::SpinLock;
use core::fmt;

const COM1: u16 = 0x3f8;

pub struct SerialPort {
    base: u16,
}

pub static SERIAL: SpinLock<SerialPort> = SpinLock::new(SerialPort { base: COM1 });

impl SerialPort {
    fn init(&mut self) {
        let b = self.base;
        // SAFETY: these are the standard 16550 UART registers for COM1.
        unsafe {
            outb(b + 1, 0x00); // disable UART interrupts
            outb(b + 3, 0x80); // enable DLAB so we can set the speed
            outb(b, 0x03); //     speed divisor low byte: 3 -> 38400 baud
            outb(b + 1, 0x00); // speed divisor high byte
            outb(b + 3, 0x03); // 8 data bits, no parity, 1 stop bit (and DLAB off)
            outb(b + 2, 0xc7); // enable and clear the FIFOs
            outb(b + 4, 0x0b); // data terminal ready + request to send
        }
    }

    fn write_byte(&mut self, byte: u8) {
        // SAFETY: standard UART registers.
        unsafe {
            // wait until the transmit buffer is empty (line status bit 5)
            while inb(self.base + 5) & 0x20 == 0 {
                core::hint::spin_loop();
            }
            outb(self.base, byte);
        }
    }
}

impl fmt::Write for SerialPort {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for byte in s.bytes() {
            if byte == b'\n' {
                self.write_byte(b'\r'); // terminals expect \r\n
            }
            self.write_byte(byte);
        }
        Ok(())
    }
}

pub fn init() {
    SERIAL.lock().init();
}
