# Build the kernel, the installer files and a bootable GRUB ISO, and run them in QEMU.
#
#   make             build the installation ISO (build/KoenK.iso)
#   make run         boot the ISO with a test hard disk attached (install or try it live);
#                    after installing, the restart boots from the test disk
#   make run-disk    boot the test hard disk only, like a PC with the OS installed
#   make run-text    like `run`, but serial output only (Ctrl+C to quit)
#   make debug       like `run`, but QEMU waits for gdb on port 1234
#   make reset-disk  throw away the test hard disk (a fresh empty one is made on the next run)
#   make check       confirm GRUB recognises the kernel as Multiboot2
#   make clean       remove all build output (including the test disk)
#
# Project layout:
#   kernel/   the Rust kernel crate (Cargo.toml, build.rs, linker.ld, src/)
#   grub/     early.cfg (built into core.img), grub.cfg (ISO menu),
#             installed.cfg (menu of the installed system)
#   rootfs/   the OS's own files: everything in here ends up in / inside KoenK OS
#   docs/     documentation
#   build/    everything this Makefile produces (ignored by git)

KERNEL_DIR := kernel
BUILD      := build

KERNEL     := $(KERNEL_DIR)/target/x86_64-unknown-none/release/kernel
ISO        := $(BUILD)/KoenK.iso
SYSTEM_IMG := $(BUILD)/system.img
CORE_IMG   := $(BUILD)/core.img
DISK       := $(BUILD)/disk.img
INITRD     := $(BUILD)/initrd.tar
STAGING    := $(BUILD)/rootfs
ISOFILES   := $(BUILD)/isofiles

ROOTFS     := rootfs
# Where the OS's source code appears inside KoenK OS.
SOURCE_DIR := usr/src/kkos
# The project files copied there (only the ones that exist), keeping the repo's
# folder layout. The kernel's files are named one by one so that kernel/target/
# (hundreds of MB of build output) never ends up inside the OS.
SYSTEM_SOURCES := $(wildcard README.md Makefile rust-toolchain.toml docs grub \
                  $(addprefix $(KERNEL_DIR)/,Cargo.toml Cargo.lock build.rs linker.ld .cargo src))

SYSTEM_SIZE := 16M
DISK_SIZE   := 512M

# GRUB modules built into core.img: BIOS disks, MBR partitions, FAT, finding
# a partition by label, the menu, and loading a Multiboot2 kernel.
GRUB_MODULES := biosdisk part_msdos fat search normal configfile multiboot2 boot

# mtools complains about image sizes that don't match old floppy/disk geometry
export MTOOLS_SKIP_CHECK := 1

QEMU := qemu-system-x86_64 -m 256M -serial stdio

.PHONY: all kernel initrd system-img core-img iso run run-disk run-text debug reset-disk check clean

all: iso

# Cargo is run from inside kernel/ because it looks for .cargo/config.toml and
# rust-toolchain.toml in the folder it runs in and the folders above it, not
# next to Cargo.toml. From kernel/ it finds both kernel/.cargo and the root's
# rust-toolchain.toml.
kernel:
	cd $(KERNEL_DIR) && cargo build --release

# The initrd: a tar archive of every file the running system will show.
# rootfs/ + the kernel + GRUB's menu + the source code. GRUB loads it next
# to the kernel, and the kernel unpacks it into its filesystem at boot.
# The .gitkeep files only exist so git keeps rootfs/'s empty folders; they
# are left out of the archive.
initrd: kernel
	rm -rf $(STAGING)
	mkdir -p $(STAGING)
	cp -r $(ROOTFS)/. $(STAGING)/
	mkdir -p $(STAGING)/boot/grub $(STAGING)/$(SOURCE_DIR)
	cp $(KERNEL) $(STAGING)/boot/kernel.bin
	cp grub/installed.cfg $(STAGING)/boot/grub/grub.cfg
	cp -r --parents $(SYSTEM_SOURCES) $(STAGING)/$(SOURCE_DIR)/
	tar --format=ustar --owner=0 --group=0 --exclude=.gitkeep -cf $(INITRD) -C $(STAGING) .

# The system partition: a FAT16 image (label MYOS) with the kernel, the
# initrd and the installed system's grub.cfg. The installer copies it onto
# the chosen partition.
system-img: kernel initrd
	mkdir -p $(BUILD)
	rm -f $(SYSTEM_IMG)
	truncate -s $(SYSTEM_SIZE) $(SYSTEM_IMG)
	mkfs.fat -F 16 -n MYOS $(SYSTEM_IMG)
	mmd -i $(SYSTEM_IMG) ::/boot ::/boot/grub
	mcopy -i $(SYSTEM_IMG) $(KERNEL) ::/boot/kernel.bin
	mcopy -i $(SYSTEM_IMG) grub/installed.cfg ::/boot/grub/grub.cfg
	mcopy -i $(SYSTEM_IMG) $(INITRD) ::/boot/initrd.tar

# GRUB for hard disks. early.cfg is built in so it can find the MYOS
# partition on its own, whichever partition number it ends up on.
core-img:
	mkdir -p $(BUILD)
	grub-mkimage -O i386-pc -o $(CORE_IMG) -p /boot/grub -c grub/early.cfg $(GRUB_MODULES)

iso: kernel initrd system-img core-img
	mkdir -p $(ISOFILES)/boot/grub $(ISOFILES)/boot/install
	cp $(KERNEL) $(ISOFILES)/boot/kernel.bin
	cp $(INITRD) $(ISOFILES)/boot/initrd.tar
	cp grub/grub.cfg $(ISOFILES)/boot/grub/grub.cfg
	cp /usr/lib/grub/i386-pc/boot.img $(ISOFILES)/boot/install/boot.img
	cp $(CORE_IMG) $(ISOFILES)/boot/install/core.img
	cp $(SYSTEM_IMG) $(ISOFILES)/boot/install/system.img
	grub-mkrescue -o $(ISO) $(ISOFILES)

# An empty test hard disk, made only if it doesn't exist yet.
$(DISK):
	mkdir -p $(BUILD)
	truncate -s $(DISK_SIZE) $(DISK)

run: iso $(DISK)
	$(QEMU) -cdrom $(ISO) -drive file=$(DISK),format=raw,if=ide -boot once=d

run-disk: $(DISK)
	$(QEMU) -drive file=$(DISK),format=raw,if=ide -boot c

run-text: iso $(DISK)
	$(QEMU) -display none -cdrom $(ISO) -drive file=$(DISK),format=raw,if=ide -boot once=d

debug: iso $(DISK)
	$(QEMU) -no-reboot -no-shutdown -s -S -cdrom $(ISO) -drive file=$(DISK),format=raw,if=ide -boot once=d

reset-disk:
	rm -f $(DISK)

check: kernel
	grub-file --is-x86-multiboot2 $(KERNEL) && echo "OK: valid Multiboot2 kernel"

clean:
	cd $(KERNEL_DIR) && cargo clean
	rm -rf $(BUILD)