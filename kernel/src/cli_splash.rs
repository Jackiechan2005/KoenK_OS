//! The welcome screen: the greeting plus the memory map GRUB passed in.


use crate::multiboot2::BootInfo;
use crate::println;
use crate::vga::{self, Color};

/// Print the welcome message and the memory map.
pub fn device_welcome(boot_info: &BootInfo) {
    vga::set_color(Color::LightGreen, Color::Black);
    println!();
    println!("Welcome to KoenK OS!");
    println!("Powered by the KoenK Kernel");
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
}