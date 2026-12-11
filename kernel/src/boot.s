# =============================================================================
# boot.s - the very first code that runs after GRUB hands over control.
#
# GRUB (using the Multiboot2 protocol) jumps to `start` with the CPU in
# 32-bit protected mode and paging switched off. Our Rust code is 64-bit, so
# this file has to:
#
#   1. check that a Multiboot2 bootloader really loaded us
#   2. check that the CPU supports 64-bit "long mode"
#   3. build page tables (long mode cannot run without paging)
#   4. switch on PAE, long mode and paging
#   5. load a 64-bit GDT and jump into 64-bit code
#   6. call kernel_main() in Rust (src/main.rs)
#
# Syntax: Intel (the default for Rust's global_asm!).
# =============================================================================


# -----------------------------------------------------------------------------
# Multiboot2 header
# GRUB searches the first 32 KiB of the kernel file for this structure. The
# linker script (linker.ld) puts this section first so GRUB finds it.
# -----------------------------------------------------------------------------
.section .multiboot_header, "a"
.align 8
mb2_header_start:
    .long 0xe85250d6                                # Multiboot2 magic number
    .long 0                                         # architecture 0 = i386 (32-bit protected mode)
    .long mb2_header_end - mb2_header_start         # header length in bytes
    # checksum: magic + architecture + length + checksum must add up to 0 (mod 2^32)
    .long 0x100000000 - (0xe85250d6 + 0 + (mb2_header_end - mb2_header_start))

    # end tag: type 0, flags 0, size 8 (there are no other tags yet)
    .align 8
    .short 0
    .short 0
    .long 8
mb2_header_end:


# -----------------------------------------------------------------------------
# 32-bit code
# -----------------------------------------------------------------------------
.section .text
.global start
.code32

start:
    mov esp, offset stack_top       # we need a stack before we can `call` anything
    mov edi, ebx                    # GRUB puts the address of its boot info in ebx; keep it in edi

    call check_multiboot
    call check_cpuid
    call check_long_mode

    call set_up_page_tables
    call enable_paging

    # Load our 64-bit GDT, then do a far jump: loading CS with the 64-bit code
    # segment is what actually moves the CPU into 64-bit mode.
    lgdt [gdt64_pointer]
    push 0x08                       # selector of the code segment (entry 1 in the GDT)
    mov eax, offset long_mode_start
    push eax                        # (via eax so it is pushed as a full 32-bit address)
    retf                            # pops EIP, then CS, so it acts as `jmp 0x08:long_mode_start`


# Error codes are shown on screen as "ERR: <code>":
#   M = not loaded by a Multiboot2 bootloader
#   C = CPU has no CPUID instruction
#   L = CPU does not support 64-bit long mode
check_multiboot:
    cmp eax, 0x36d76289             # a Multiboot2 bootloader leaves this magic value in eax
    jne .Lno_multiboot
    ret
.Lno_multiboot:
    mov al, 'M'
    jmp boot_error


# CPUID exists if we can flip bit 21 (the ID bit) in EFLAGS.
check_cpuid:
    pushfd
    pop eax
    mov ecx, eax                    # keep the original EFLAGS
    xor eax, 1 << 21                # flip the ID bit
    push eax
    popfd
    pushfd
    pop eax                         # read EFLAGS back: did the bit stay flipped?
    push ecx
    popfd                           # restore the original EFLAGS
    cmp eax, ecx
    je .Lno_cpuid
    ret
.Lno_cpuid:
    mov al, 'C'
    jmp boot_error


check_long_mode:
    mov eax, 0x80000000             # ask CPUID for the highest extended function
    cpuid
    cmp eax, 0x80000001
    jb .Lno_long_mode               # too old to even report long mode
    mov eax, 0x80000001             # extended processor info
    cpuid
    test edx, 1 << 29               # bit 29 = LM (long mode)
    jz .Lno_long_mode
    ret
.Lno_long_mode:
    mov al, 'L'
    jmp boot_error


# Identity-map the first 1 GiB of memory (virtual address X = physical address X):
#   P4 entry 0          -> P3 table
#   P3 entry 0          -> P2 table
#   P2 entries 0..511   -> 512 huge pages of 2 MiB each = 1 GiB
set_up_page_tables:
    mov eax, offset p3_table
    or eax, 0x3                     # flags: present | writable
    mov dword ptr [p4_table], eax

    mov eax, offset p2_table
    or eax, 0x3                     # flags: present | writable
    mov dword ptr [p3_table], eax

    xor ecx, ecx                    # ecx = page counter
.Lmap_p2_table:
    mov eax, 0x200000               # 2 MiB
    mul ecx                         # eax = start address of page number ecx
    or eax, 0x83                    # flags: present | writable | huge page
    mov dword ptr [p2_table + ecx * 8], eax
    inc ecx
    cmp ecx, 512
    jne .Lmap_p2_table
    ret


enable_paging:
    mov eax, offset p4_table        # tell the CPU where the top-level page table is
    mov cr3, eax

    mov eax, cr4
    or eax, 1 << 5                  # CR4.PAE: Physical Address Extension (needed for long mode)
    mov cr4, eax

    mov ecx, 0xC0000080             # EFER model-specific register
    rdmsr
    or eax, 1 << 8                  # EFER.LME: Long Mode Enable
    wrmsr

    mov eax, cr0
    or eax, 1 << 31                 # CR0.PG: turn paging on
    mov cr0, eax
    ret


# Print "ERR: X" in white on red in the top-left corner of the screen, where X
# is the ASCII code in al, then stop the CPU.
boot_error:
    mov dword ptr [0xb8000], 0x4f524f45     # "ER"
    mov dword ptr [0xb8004], 0x4f3a4f52     # "R:"
    mov dword ptr [0xb8008], 0x4f204f20     # "  "
    mov byte ptr [0xb800a], al              # the error code
.Lerror_halt:
    cli
    hlt
    jmp .Lerror_halt


# -----------------------------------------------------------------------------
# 64-bit code
# -----------------------------------------------------------------------------
.code64

long_mode_start:
    # Segment registers are mostly unused in 64-bit mode, but they must not
    # keep stale values from GRUB's 32-bit setup.
    xor eax, eax
    mov ss, ax
    mov ds, ax
    mov es, ax
    mov fs, ax
    mov gs, ax

    lea rsp, [rip + stack_top]      # reload the full 64-bit stack pointer
    mov edi, edi                    # clear the top half of rdi; rdi = 1st argument (boot info address)
    cld                             # the Rust calling convention expects the direction flag cleared
    call kernel_main                # src/main.rs; it never returns

.Lhalt_forever:
    cli
    hlt
    jmp .Lhalt_forever


# -----------------------------------------------------------------------------
# Global Descriptor Table
# In long mode segmentation is mostly switched off, but the CPU still needs a
# GDT with one 64-bit code segment.
# -----------------------------------------------------------------------------
.section .rodata
.align 8
gdt64:
    .quad 0                                                 # entry 0: the required null descriptor
    .quad (1 << 43) | (1 << 44) | (1 << 47) | (1 << 53)     # entry 1 (selector 0x08): code segment
                                                            #   43 executable, 44 code/data,
                                                            #   47 present, 53 64-bit
gdt64_pointer:
    .short gdt64_pointer - gdt64 - 1                        # size of the GDT minus 1
    .quad gdt64                                             # address of the GDT


# -----------------------------------------------------------------------------
# Uninitialised memory: page tables and the kernel stack
# GRUB fills .bss with zeros when it loads the kernel.
# -----------------------------------------------------------------------------
.section .bss
.align 4096
p4_table:
    .skip 4096
p3_table:
    .skip 4096
p2_table:
    .skip 4096
stack_bottom:
    .skip 65536                     # 64 KiB kernel stack (grows downwards)
stack_top:


# Leave the assembler in 64-bit mode for the Rust code that follows.
.code64
.section .text
