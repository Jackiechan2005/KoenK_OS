/*
 * linker.ld - tells the linker where each part of the kernel goes in memory.
 *
 * GRUB loads the kernel at the physical addresses given here. 1 MiB is the
 * traditional spot: everything below it is full of BIOS and legacy hardware
 * areas (including the VGA text buffer at 0xB8000).
 */

ENTRY(start)                        /* the `start` label in src/boot.s */

SECTIONS {
    . = 1M;

    /* The Multiboot2 header has to come first, so GRUB finds it within the
       first 32 KiB of the file. KEEP stops the linker throwing it away. */
    .boot : {
        KEEP(*(.multiboot_header))
    }

    .text : ALIGN(4K) {
        *(.text .text.*)
    }

    .rodata : ALIGN(4K) {
        *(.rodata .rodata.*)
    }

    .data : ALIGN(4K) {
        *(.data .data.*)
    }

    .bss : ALIGN(4K) {
        *(.bss .bss.*)
    }
}
