//! Kernel entry point.
//!
//! Boot order:  BIOS -> GRUB -> src/boot.s (32-bit -> 64-bit) -> kernel_main() below

#![no_std] // no standard library: there is no operating system underneath us
#![no_main] // no normal `main()`: boot.s calls `kernel_main` directly
extern crate alloc;

mod mbr;
mod keyboard;
mod installer;
mod ata;
mod multiboot2;
mod port;
mod serial;
mod spinlock;
mod vga;
mod fs;
mod heap;
mod shell;
mod initrd;
mod bar;
mod settings;
mod clock;
mod config;

use core::fmt;
use core::panic::PanicInfo;
use vga::Color;

// Pull the assembly boot code into the kernel.
core::arch::global_asm!(include_str!("boot.s"));

/// Called from boot.s once the CPU is in 64-bit mode.
/// `multiboot_info_addr` is the address of the boot information GRUB gave us.
#[unsafe(no_mangle)]
pub extern "C" fn kernel_main(multiboot_info_addr: usize) -> ! {
    serial::init();
    vga::clear_screen();
    heap::init();

    // SAFETY: boot.s checked that a Multiboot2 bootloader started us, so this
    // address points to a valid Multiboot2 information structure.
    let boot_info = unsafe { multiboot2::BootInfo::new(multiboot_info_addr) };

    // Started from the "Install" menu entry? Then run the installer instead.
    let cmdline = boot_info.command_line().unwrap_or("");
    if cmdline.split(' ').any(|word| word == "install") {
        installer::run(&boot_info);
    }

    if cmdline.split(' ').any(|word| word == "keymap=be") {
        keyboard::set_layout(keyboard::Layout::BelgianAzerty);
    }

    bar::init();
    vga::set_color(Color::LightGreen, Color::Black);
    println!("Welcome to KoenK OS!");
    println!("Powerd By KoenK Kernel");
    vga::set_color(Color::LightGray, Color::Black);
    println!("The kernel is running in 64-bit long mode.");
    println!();

    if let Some(cmdline) = boot_info.command_line().filter(|c| !c.is_empty()) {
        println!("Command line: {cmdline}");
    }

    println!();
    println!("Memory map from the bootloader:");
    let mut usable_bytes = 0;
    if let Some(regions) = boot_info.memory_map() {
        for region in regions {
            println!(
                "  {:#018x} - {:#018x}  {}",
                region.base,
                region.base + region.length,
                region.kind_name()
            );
            if region.is_usable() {
                usable_bytes += region.length;
            }
        }
    }
    println!("Usable RAM: {} MiB", usable_bytes / (1024 * 1024));

    shell::run(&boot_info)
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    unsafe {
        vga::WRITER.force_unlock();
        serial::SERIAL.force_unlock();
    }
    vga::set_color(Color::White, Color::Red);
    println!();
    println!("KERNEL PANIC: {info}");
    hlt_loop()
}

/// Stop the CPU. `hlt` sleeps until the next interrupt; interrupts are off, so
/// that means forever. The loop is a safety net in case one arrives anyway.
pub fn hlt_loop() -> ! {
    loop {
        // SAFETY: cli/hlt only stop the CPU; they touch no memory.
        unsafe { core::arch::asm!("cli", "hlt", options(nomem, nostack)) };
    }
}

/// Print to the screen and the serial port.
#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => ($crate::_print(format_args!($($arg)*)));
}

/// Print to the screen and the serial port, followed by a newline.
#[macro_export]
macro_rules! println {
    () => ($crate::print!("\n"));
    ($($arg:tt)*) => ($crate::print!("{}\n", format_args!($($arg)*)));
}

#[doc(hidden)]
pub fn _print(args: fmt::Arguments) {
    use core::fmt::Write;
    let _ = vga::WRITER.lock().write_fmt(args);
    let _ = serial::SERIAL.lock().write_fmt(args);
}
