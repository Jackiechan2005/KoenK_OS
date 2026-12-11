//! ATA (IDE) hard disk driver using PIO ("programmed I/O"): the CPU moves
//! every 16-bit word itself through an I/O port and polls the status
//! register to know when the disk is ready. Slow, but simple.
//!
//! A PC has two ATA buses, each with up to two drives (master and slave):
//!
//!   bus         I/O ports      control port
//!   primary     0x1F0-0x1F7    0x3F6
//!   secondary   0x170-0x177    0x376
//!
//! Registers, as offsets from the bus's I/O base:
//!
//!   +0  data (16-bit)            +4  LBA bits 8-15  (and 32-39 for LBA48)
//!   +1  error (read)             +5  LBA bits 16-23 (and 40-47 for LBA48)
//!   +2  sector count             +6  drive select (+ LBA bits 24-27 for LBA28)
//!   +3  LBA bits 0-7 (24-31)     +7  status (read) / command (write)
//!
//! Disks are addressed in 512-byte sectors by number: the LBA ("logical
//! block address"). LBA28 reaches 128 GiB; LBA48 is used when the disk
//! supports it.
//!
//! In a VM, give the disk an IDE controller (QEMU's `-hda` does this).
//! SATA (AHCI), SCSI and NVMe controllers need their own drivers.

use crate::port::{inb, inw, outb, outw};

pub const SECTOR_SIZE: usize = 512;

// status register bits
const STATUS_ERR: u8 = 0x01; // the last command failed
const STATUS_DRQ: u8 = 0x08; // data is ready to be read or written
const STATUS_DF: u8 = 0x20; //  drive fault
const STATUS_BSY: u8 = 0x80; // drive is busy; ignore the other bits

// commands
const CMD_READ: u8 = 0x20;
const CMD_READ_EXT: u8 = 0x24;
const CMD_WRITE: u8 = 0x30;
const CMD_WRITE_EXT: u8 = 0x34;
const CMD_FLUSH: u8 = 0xe7;
const CMD_FLUSH_EXT: u8 = 0xea;
const CMD_IDENTIFY: u8 = 0xec;

/// Sectors per read/write command (the most one LBA28 command can do).
const MAX_SECTORS_PER_COMMAND: usize = 256;

/// How many times to poll the status register before giving up.
const TIMEOUT: u32 = 10_000_000;

#[derive(Debug, Clone, Copy)]
pub enum AtaError {
    Timeout,
    DeviceError(u8),
    DeviceFault,
    OutOfRange,
}

impl core::fmt::Display for AtaError {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        match self {
            AtaError::Timeout => write!(f, "the drive stopped responding"),
            AtaError::DeviceError(code) => write!(f, "the drive reported error {code:#04x}"),
            AtaError::DeviceFault => write!(f, "drive fault"),
            AtaError::OutOfRange => write!(f, "sector number past the end of the disk"),
        }
    }
}

#[derive(Clone, Copy)]
pub struct Drive {
    io: u16,
    ctrl: u16,
    slave: bool,
    lba48: bool,
    model: [u8; 40],
    /// Size of the disk in 512-byte sectors.
    pub sectors: u64,
}

/// Look for ATA hard disks on both buses. CD/DVD drives (ATAPI) are skipped.
pub fn detect() -> [Option<Drive>; 4] {
    [
        identify(0x1f0, 0x3f6, false),
        identify(0x1f0, 0x3f6, true),
        identify(0x170, 0x376, false),
        identify(0x170, 0x376, true),
    ]
}

/// Send IDENTIFY to one drive position and read its 512-byte answer.
fn identify(io: u16, ctrl: u16, slave: bool) -> Option<Drive> {
    let mut data = [0u16; 256];
    // SAFETY: standard ATA ports; IDENTIFY only reads information.
    unsafe {
        if inb(io + 7) == 0xff {
            return None; // "floating bus": no controller or no drives here
        }
        outb(ctrl, 0x02); // nIEN: the drive must not raise interrupts, we poll
        outb(io + 6, if slave { 0xb0 } else { 0xa0 });
        for _ in 0..4 {
            inb(ctrl); // ~400 ns delay so the drive notices the select
        }
        outb(io + 2, 0);
        outb(io + 3, 0);
        outb(io + 4, 0);
        outb(io + 5, 0);
        outb(io + 7, CMD_IDENTIFY);
        if inb(io + 7) == 0 {
            return None; // status 0: no drive at this position
        }

        let mut waited = 0;
        while inb(io + 7) & STATUS_BSY != 0 {
            waited += 1;
            if waited > TIMEOUT {
                return None;
            }
        }
        // ATAPI (CD-ROM) and SATA devices put a signature in these registers
        // instead of answering IDENTIFY. We only handle plain ATA disks.
        if inb(io + 4) != 0 || inb(io + 5) != 0 {
            return None;
        }
        loop {
            let status = inb(io + 7);
            if status & STATUS_ERR != 0 {
                return None;
            }
            if status & STATUS_DRQ != 0 {
                break;
            }
        }
        for word in data.iter_mut() {
            *word = inw(io);
        }
    }

    // The IDENTIFY answer is 256 words full of facts about the drive.
    let lba48 = data[83] & (1 << 10) != 0;
    let sectors = if lba48 {
        // words 100-103: number of sectors (LBA48)
        (data[100] as u64)
            | (data[101] as u64) << 16
            | (data[102] as u64) << 32
            | (data[103] as u64) << 48
    } else {
        // words 60-61: number of sectors (LBA28)
        (data[60] as u64) | (data[61] as u64) << 16
    };
    if sectors == 0 {
        return None;
    }

    // words 27-46: model name, 2 characters per word, high byte first
    let mut model = [b' '; 40];
    for i in 0..20 {
        let word = data[27 + i];
        model[i * 2] = (word >> 8) as u8;
        model[i * 2 + 1] = word as u8;
    }

    Some(Drive {
        io,
        ctrl,
        slave,
        lba48,
        model,
        sectors,
    })
}

impl Drive {
    pub fn name(&self) -> &'static str {
        match (self.io, self.slave) {
            (0x1f0, false) => "ata0-master",
            (0x1f0, true) => "ata0-slave",
            (_, false) => "ata1-master",
            (_, true) => "ata1-slave",
        }
    }

    pub fn model(&self) -> &str {
        core::str::from_utf8(&self.model).unwrap_or("unknown").trim()
    }

    fn status(&self) -> u8 {
        // SAFETY: reading the status register has no side effects we care about.
        unsafe { inb(self.io + 7) }
    }

    /// Reading the control port 4 times takes ~400 ns: the time a drive
    /// needs before its status register is up to date.
    fn delay_400ns(&self) {
        for _ in 0..4 {
            // SAFETY: alternate status register, read-only.
            unsafe { inb(self.ctrl) };
        }
    }

    fn wait_not_busy(&self) -> Result<u8, AtaError> {
        for _ in 0..TIMEOUT {
            let status = self.status();
            if status & STATUS_BSY == 0 {
                return Ok(status);
            }
        }
        Err(AtaError::Timeout)
    }

    /// Wait until the drive wants the next sector of data (DRQ).
    fn wait_for_data(&self) -> Result<(), AtaError> {
        self.delay_400ns();
        for _ in 0..TIMEOUT {
            let status = self.status();
            if status & STATUS_BSY != 0 {
                continue;
            }
            if status & STATUS_ERR != 0 {
                // SAFETY: error register, read-only.
                return Err(AtaError::DeviceError(unsafe { inb(self.io + 1) }));
            }
            if status & STATUS_DF != 0 {
                return Err(AtaError::DeviceFault);
            }
            if status & STATUS_DRQ != 0 {
                return Ok(());
            }
        }
        Err(AtaError::Timeout)
    }

    /// Program the registers for a transfer of `count` sectors (1..=256)
    /// starting at `lba`, then send the command.
    fn start_transfer(&self, lba: u64, count: usize, cmd: u8, cmd_ext: u8) -> Result<(), AtaError> {
        if count == 0 || count > MAX_SECTORS_PER_COMMAND || lba + count as u64 > self.sectors {
            return Err(AtaError::OutOfRange);
        }
        let slave_bit = if self.slave { 0x10 } else { 0 };
        let io = self.io;
        // SAFETY: standard ATA registers.
        unsafe {
            if self.lba48 {
                outb(io + 6, 0x40 | slave_bit); // LBA mode
                self.delay_400ns();
                self.wait_not_busy()?;
                // LBA48: write the high bytes first, then the low bytes
                outb(io + 2, (count >> 8) as u8);
                outb(io + 3, (lba >> 24) as u8);
                outb(io + 4, (lba >> 32) as u8);
                outb(io + 5, (lba >> 40) as u8);
                outb(io + 2, count as u8);
                outb(io + 3, lba as u8);
                outb(io + 4, (lba >> 8) as u8);
                outb(io + 5, (lba >> 16) as u8);
                outb(io + 7, cmd_ext);
            } else {
                // LBA28: the top 4 bits of the address go in the select register
                outb(io + 6, 0xe0 | slave_bit | ((lba >> 24) & 0x0f) as u8);
                self.delay_400ns();
                self.wait_not_busy()?;
                outb(io + 2, count as u8); // 256 is sent as 0
                outb(io + 3, lba as u8);
                outb(io + 4, (lba >> 8) as u8);
                outb(io + 5, (lba >> 16) as u8);
                outb(io + 7, cmd);
            }
        }
        Ok(())
    }

    /// Read sectors starting at `lba` into `buf` (length: a multiple of 512).
    pub fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), AtaError> {
        assert!(buf.len() % SECTOR_SIZE == 0);
        let chunk_bytes = MAX_SECTORS_PER_COMMAND * SECTOR_SIZE;
        for (i, chunk) in buf.chunks_mut(chunk_bytes).enumerate() {
            let lba = lba + (i * MAX_SECTORS_PER_COMMAND) as u64;
            self.start_transfer(lba, chunk.len() / SECTOR_SIZE, CMD_READ, CMD_READ_EXT)?;
            for sector in chunk.chunks_mut(SECTOR_SIZE) {
                self.wait_for_data()?;
                for pair in sector.chunks_mut(2) {
                    // SAFETY: the drive has data ready (DRQ).
                    let word = unsafe { inw(self.io) };
                    pair[0] = word as u8;
                    pair[1] = (word >> 8) as u8;
                }
            }
        }
        Ok(())
    }

    /// Write `data` (length: a multiple of 512) to the disk starting at `lba`.
    pub fn write(&self, lba: u64, data: &[u8]) -> Result<(), AtaError> {
        assert!(data.len() % SECTOR_SIZE == 0);
        let chunk_bytes = MAX_SECTORS_PER_COMMAND * SECTOR_SIZE;
        for (i, chunk) in data.chunks(chunk_bytes).enumerate() {
            let lba = lba + (i * MAX_SECTORS_PER_COMMAND) as u64;
            self.start_transfer(lba, chunk.len() / SECTOR_SIZE, CMD_WRITE, CMD_WRITE_EXT)?;
            for sector in chunk.chunks(SECTOR_SIZE) {
                self.wait_for_data()?;
                for pair in sector.chunks(2) {
                    // SAFETY: the drive is waiting for data (DRQ).
                    unsafe { outw(self.io, u16::from_le_bytes([pair[0], pair[1]])) };
                }
            }
            self.wait_not_busy()?;
        }
        Ok(())
    }

    /// Fill `count` sectors starting at `lba` with zeros.
    pub fn write_zeros(&self, lba: u64, count: u64) -> Result<(), AtaError> {
        let mut done = 0;
        while done < count {
            let n = (count - done).min(MAX_SECTORS_PER_COMMAND as u64) as usize;
            self.start_transfer(lba + done, n, CMD_WRITE, CMD_WRITE_EXT)?;
            for _ in 0..n {
                self.wait_for_data()?;
                for _ in 0..SECTOR_SIZE / 2 {
                    // SAFETY: the drive is waiting for data (DRQ).
                    unsafe { outw(self.io, 0) };
                }
            }
            self.wait_not_busy()?;
            done += n as u64;
        }
        Ok(())
    }

    /// Ask the drive to move everything from its write cache onto the disk.
    pub fn flush(&self) -> Result<(), AtaError> {
        let slave_bit = if self.slave { 0x10 } else { 0 };
        // SAFETY: standard ATA registers.
        unsafe {
            outb(self.io + 6, 0x40 | slave_bit);
            self.delay_400ns();
            outb(self.io + 7, if self.lba48 { CMD_FLUSH_EXT } else { CMD_FLUSH });
        }
        self.delay_400ns();
        let status = self.wait_not_busy()?;
        if status & STATUS_ERR != 0 {
            // SAFETY: error register, read-only.
            return Err(AtaError::DeviceError(unsafe { inb(self.io + 1) }));
        }
        Ok(())
    }
}
