//! The MBR (Master Boot Record): sector 0 of a disk, holding boot code and
//! the partition table.
//!
//!   bytes   0..440   boot code (GRUB's boot.img goes here)
//!   bytes 440..444   disk signature (an ID number)
//!   bytes 446..510   4 partition entries, 16 bytes each
//!   bytes 510..512   0x55 0xAA  ("this sector is a valid MBR")
//!
//! One partition entry:
//!
//!   +0      status: 0x80 = bootable ("active"), 0x00 = not
//!   +1..4   first sector in old CHS format (unused, we use LBA)
//!   +4      partition type (0x0E = FAT16, 0x83 = Linux, ...)
//!   +5..8   last sector in CHS format (unused)
//!   +8..12  first sector (LBA, u32)
//!   +12..16 number of sectors (u32)
//!
//! Because the numbers are 32-bit, MBR can describe disks up to 2 TiB.

pub const BOOT_CODE_SIZE: usize = 440;
const DISK_SIGNATURE: usize = 440;
const TABLE: usize = 446;
const ENTRY_SIZE: usize = 16;

/// "No CHS address": tells old software to use the LBA fields instead.
const CHS_UNUSED: [u8; 3] = [0xfe, 0xff, 0xff];

#[derive(Clone, Copy)]
pub struct Partition {
    pub bootable: bool,
    pub kind: u8,
    pub start: u32,
    pub sectors: u32,
}

impl Partition {
    pub fn is_used(&self) -> bool {
        self.kind != 0 && self.sectors != 0
    }

    /// An "extended" partition is only a container for more partitions.
    pub fn is_extended(&self) -> bool {
        matches!(self.kind, 0x05 | 0x0f | 0x85)
    }

    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            0x00 => "empty",
            0x01 => "FAT12",
            0x04 | 0x06 | 0x0e => "FAT16",
            0x05 | 0x0f | 0x85 => "extended",
            0x07 => "NTFS/exFAT",
            0x0b | 0x0c => "FAT32",
            0x82 => "Linux swap",
            0x83 => "Linux",
            0x8e => "Linux LVM",
            0xee => "GPT",
            0xef => "EFI system",
            _ => "other",
        }
    }
}

pub struct Mbr {
    pub bytes: [u8; 512],
}

impl Mbr {
    pub fn from_bytes(bytes: [u8; 512]) -> Self {
        Mbr { bytes }
    }

    /// A blank MBR: no boot code, no partitions, valid signature.
    pub fn empty(disk_signature: u32) -> Self {
        let mut mbr = Mbr { bytes: [0; 512] };
        mbr.bytes[DISK_SIGNATURE..DISK_SIGNATURE + 4].copy_from_slice(&disk_signature.to_le_bytes());
        mbr.bytes[510] = 0x55;
        mbr.bytes[511] = 0xaa;
        mbr
    }

    pub fn is_valid(&self) -> bool {
        self.bytes[510] == 0x55 && self.bytes[511] == 0xaa
    }

    /// GPT disks keep a "protective" MBR with one partition of type 0xEE.
    pub fn is_gpt(&self) -> bool {
        (0..4).any(|i| self.partition(i).kind == 0xee)
    }

    pub fn disk_signature(&self) -> u32 {
        let b = &self.bytes[DISK_SIGNATURE..DISK_SIGNATURE + 4];
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    }

    pub fn partition(&self, index: usize) -> Partition {
        let e = &self.bytes[TABLE + index * ENTRY_SIZE..TABLE + (index + 1) * ENTRY_SIZE];
        Partition {
            bootable: e[0] == 0x80,
            kind: e[4],
            start: u32::from_le_bytes([e[8], e[9], e[10], e[11]]),
            sectors: u32::from_le_bytes([e[12], e[13], e[14], e[15]]),
        }
    }

    pub fn set_partition(&mut self, index: usize, p: Partition) {
        let e = &mut self.bytes[TABLE + index * ENTRY_SIZE..TABLE + (index + 1) * ENTRY_SIZE];
        e[0] = if p.bootable { 0x80 } else { 0x00 };
        e[1..4].copy_from_slice(&CHS_UNUSED);
        e[4] = p.kind;
        e[5..8].copy_from_slice(&CHS_UNUSED);
        e[8..12].copy_from_slice(&p.start.to_le_bytes());
        e[12..16].copy_from_slice(&p.sectors.to_le_bytes());
    }

    /// Mark one partition bootable and all the others not.
    pub fn set_bootable(&mut self, index: usize) {
        for i in 0..4 {
            self.bytes[TABLE + i * ENTRY_SIZE] = if i == index { 0x80 } else { 0x00 };
        }
    }

    /// Copy the boot code part of `code` (GRUB's boot.img) into the MBR,
    /// keeping the disk signature and the partition table.
    pub fn set_boot_code(&mut self, code: &[u8]) {
        self.bytes[..BOOT_CODE_SIZE].copy_from_slice(&code[..BOOT_CODE_SIZE]);
    }

    /// Lowest start sector of any partition in use (the end of the free
    /// gap after the MBR, where GRUB's core.img has to fit).
    pub fn first_partition_start(&self) -> Option<u32> {
        (0..4)
            .map(|i| self.partition(i))
            .filter(|p| p.is_used())
            .map(|p| p.start)
            .min()
    }
}
