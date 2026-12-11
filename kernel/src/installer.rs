//! The installer: copies the OS from the installation ISO onto a hard disk,
//! so the computer can boot from that disk without the ISO.
//!
//! It runs instead of the normal kernel when GRUB passes `install` on the
//! kernel command line (the "Install" entry in grub/grub.cfg). GRUB also
//! loads three files into memory for it ("modules"):
//!
//!   boot.img    GRUB's boot code for the MBR (512 bytes)
//!   core.img    the rest of GRUB; it lives in the gap right after the MBR
//!   system.img  a ready-made FAT16 partition, labelled MYOS, holding
//!               /boot/kernel.bin and /boot/grub/grub.cfg
//!
//! What ends up on the disk:
//!
//!   sector 0              MBR: boot.img's code + the partition table
//!   sectors 1..N          core.img
//!   the chosen partition  system.img, copied sector by sector
//!
//! Booting from the disk afterwards:
//!   BIOS -> MBR (boot.img) -> core.img -> finds the partition labelled MYOS
//!   -> reads /boot/grub/grub.cfg -> loads /boot/kernel.bin

use crate::ata::{self, AtaError, Drive, SECTOR_SIZE};
use crate::keyboard::{self, Key};
use crate::mbr::{Mbr, Partition};
use crate::multiboot2::BootInfo;
use crate::vga::{self, Color};
use crate::{print, println};
use core::fmt;

/// New partitions start at sector 2048 (1 MiB), like modern partitioning
/// tools. That leaves plenty of room for core.img before it.
const NEW_PARTITION_START: u32 = 2048;
/// core.img goes right after the MBR.
const CORE_IMG_LBA: u64 = 1;
/// Partition type for the system partition: FAT16 (LBA).
const PARTITION_TYPE: u8 = 0x0e;
/// boot.s only maps the first 1 GiB of memory, so the modules must be inside it.
const MAPPED_MEMORY: usize = 1 << 30;
/// Offset in boot.img of the 64-bit sector number where core.img starts.
const BOOT_IMG_CORE_SECTOR: usize = 0x5c;
/// Offset in core.img's first sector of its "blocklist": where the rest of
/// core.img is (start sector u64, number of sectors u16).
const CORE_IMG_BLOCKLIST: usize = 500;
/// Offset in a FAT boot sector of "hidden sectors": the partition's start.
const FAT_HIDDEN_SECTORS: usize = 0x1c;

/// The three files GRUB loaded for us.
struct Payload {
    boot_img: &'static [u8],
    core_img: &'static [u8],
    system_img: &'static [u8],
}

impl Payload {
    fn core_sectors(&self) -> u64 {
        sectors_for(self.core_img.len())
    }
    fn system_sectors(&self) -> u64 {
        sectors_for(self.system_img.len())
    }
}

/// Where to install.
#[derive(Clone, Copy)]
struct Target {
    /// position in the partition table (0..4)
    index: usize,
    partition: Partition,
    /// true = throw away the partition table and make one big partition
    whole_disk: bool,
}

enum Problem {
    MissingFile(&'static str),
    FileNotMapped(&'static str),
    BadFile(&'static str),
    Disk(AtaError),
    VerifyFailed(u64),
}

impl From<AtaError> for Problem {
    fn from(error: AtaError) -> Self {
        Problem::Disk(error)
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Problem::MissingFile(name) => {
                write!(f, "GRUB did not load {name}. Check the module2 lines in grub.cfg.")
            }
            Problem::FileNotMapped(name) => {
                write!(f, "{name} was loaded above 1 GiB, outside the memory boot.s maps.")
            }
            Problem::BadFile(name) => write!(f, "{name} is damaged or has the wrong size."),
            Problem::Disk(error) => write!(f, "disk error: {error}"),
            Problem::VerifyFailed(lba) => {
                write!(f, "sector {lba} did not read back what was written.")
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The installer flow
// ---------------------------------------------------------------------------

/// Run the installer. Never returns: it ends by restarting the computer.
pub fn run(boot_info: &BootInfo) -> ! {
    let payload = match load_payload(boot_info) {
        Ok(payload) => payload,
        Err(problem) => fail(problem),
    };
    keyboard::flush();

    loop {
        // Step 1
        let Some(drive) = choose_disk() else {
            keyboard::reboot();
        };
        loop {
            // Step 2 (Esc goes back to step 1)
            let Some(target) = choose_partition(&drive, &payload) else {
                break;
            };
            // Step 3 (Esc goes back to step 2)
            let Some(wipe) = ask_wipe(&target) else {
                continue;
            };
            // Step 4 (Esc goes back to step 2)
            if !confirm(&drive, &target, wipe, &payload) {
                continue;
            }
            match install(&drive, &target, wipe, &payload) {
                Ok(()) => finished(),
                Err(problem) => fail(problem),
            }
        }
    }
}

/// Find the three files GRUB loaded and check they look right.
fn load_payload(boot_info: &BootInfo) -> Result<Payload, Problem> {
    let file = |name: &'static str| -> Result<&'static [u8], Problem> {
        let module = boot_info.module(name).ok_or(Problem::MissingFile(name))?;
        if module.end > MAPPED_MEMORY {
            return Err(Problem::FileNotMapped(name));
        }
        Ok(module.bytes())
    };
    let payload = Payload {
        boot_img: file("boot.img")?,
        core_img: file("core.img")?,
        system_img: file("system.img")?,
    };

    let boot = payload.boot_img;
    if boot.len() != SECTOR_SIZE || boot[510] != 0x55 || boot[511] != 0xaa {
        return Err(Problem::BadFile("boot.img"));
    }
    if payload.core_img.len() < SECTOR_SIZE
        || CORE_IMG_LBA + payload.core_sectors() > NEW_PARTITION_START as u64
    {
        return Err(Problem::BadFile("core.img"));
    }
    let system = payload.system_img;
    if system.len() < SECTOR_SIZE || system.len() % SECTOR_SIZE != 0 || system[510..512] != [0x55, 0xaa] {
        return Err(Problem::BadFile("system.img"));
    }
    Ok(payload)
}

/// Step 1: pick a disk. `None` = the user cancelled.
fn choose_disk() -> Option<Drive> {
    let mut drives = [None; 4];
    let mut count = 0;
    for drive in ata::detect().into_iter().flatten() {
        drives[count] = Some(drive);
        count += 1;
    }

    loop {
        title_bar(format_args!(" kk OS installer  |  Step 1 of 4: choose a disk"));
        if count == 0 {
            println!("No IDE/ATA hard disk was found.");
            println!();
            println!("In a virtual machine, attach the disk to an IDE controller.");
            println!("Press any key to restart.");
            keyboard::wait_key();
            return None;
        }

        println!("Which disk should kk OS be installed on?");
        println!();
        for (i, drive) in drives.iter().flatten().enumerate() {
            println!(
                "  {})  {:<12} {:<28.28} {}",
                i + 1,
                drive.name(),
                drive.model(),
                Size(drive.sectors)
            );
        }
        println!();
        println!("  Esc)  cancel and restart");

        match keyboard::wait_key() {
            Key::Char(c) if ('1'..='4').contains(&c) => {
                let index = c as usize - '1' as usize;
                if index < count {
                    return drives[index];
                }
            }
            Key::Escape => return None,
            _ => {}
        }
    }
}

/// Step 2: pick a partition, or the whole disk. `None` = go back.
fn choose_partition(drive: &Drive, payload: &Payload) -> Option<Target> {
    let mut sector = [0u8; SECTOR_SIZE];
    if let Err(error) = drive.read(0, &mut sector) {
        notice(format_args!("Could not read the disk: {error}"));
        return None;
    }
    let mbr = Mbr::from_bytes(sector);
    let table_usable = mbr.is_valid() && !mbr.is_gpt();
    // core.img needs sectors 1..=N to be free, before the first partition.
    let room_for_grub = mbr
        .first_partition_start()
        .is_none_or(|start| start as u64 > CORE_IMG_LBA + payload.core_sectors() - 1);

    loop {
        title_bar(format_args!(" kk OS installer  |  Step 2 of 4: choose a partition"));
        println!("Disk: {} {} ({})", drive.name(), drive.model(), Size(drive.sectors));
        println!();

        if !mbr.is_valid() {
            println!("This disk has no partition table (it is empty or unformatted).");
        } else if mbr.is_gpt() {
            println!("This disk uses a GPT partition table, which this installer");
            println!("can't change yet.");
        } else if mbr.first_partition_start().is_none() {
            println!("This disk has a partition table but no partitions.");
        } else {
            for i in 0..4 {
                let p = mbr.partition(i);
                if !p.is_used() {
                    continue;
                }
                print!("  {})  {:<11} start {:<10} {}", i + 1, p.kind_name(), p.start, Size(p.sectors as u64));
                if let Some(reason) = unusable_reason(&p, room_for_grub, payload) {
                    print!("  ({reason})");
                }
                println!();
            }
        }
        println!();
        println!("  e)    erase the WHOLE disk and create one new partition");
        println!("  Esc)  back");

        match keyboard::wait_key() {
            Key::Char('e') => {
                let needed = NEW_PARTITION_START as u64 + payload.system_sectors();
                if drive.sectors < needed {
                    notice(format_args!("This disk is too small (needs {}).", Size(needed)));
                    continue;
                }
                // MBR can't describe more than 2^32 - 1 sectors (2 TiB).
                let sectors = (drive.sectors - NEW_PARTITION_START as u64).min(u32::MAX as u64);
                return Some(Target {
                    index: 0,
                    partition: Partition {
                        bootable: true,
                        kind: PARTITION_TYPE,
                        start: NEW_PARTITION_START,
                        sectors: sectors as u32,
                    },
                    whole_disk: true,
                });
            }
            Key::Char(c) if table_usable && ('1'..='4').contains(&c) => {
                let index = c as usize - '1' as usize;
                let partition = mbr.partition(index);
                if !partition.is_used() {
                    continue;
                }
                if let Some(reason) = unusable_reason(&partition, room_for_grub, payload) {
                    notice(format_args!("Partition {} can't be used: {reason}.", index + 1));
                    continue;
                }
                return Some(Target {
                    index,
                    partition,
                    whole_disk: false,
                });
            }
            Key::Escape => return None,
            _ => {}
        }
    }
}

fn unusable_reason(p: &Partition, room_for_grub: bool, payload: &Payload) -> Option<&'static str> {
    if p.is_extended() {
        Some("extended partition")
    } else if (p.sectors as u64) < payload.system_sectors() {
        Some("too small")
    } else if !room_for_grub {
        Some("no room for GRUB in front of it")
    } else {
        None
    }
}

/// Step 3: wipe or not. `None` = go back.
fn ask_wipe(target: &Target) -> Option<bool> {
    loop {
        title_bar(format_args!(" kk OS installer  |  Step 3 of 4: wipe the partition?"));
        println!("The installer can fill the partition with zeros first. That removes");
        println!("every trace of old data, but takes a while on big partitions.");
        println!();
        println!("Without wiping, only the space the system needs is overwritten.");
        println!("The old files become unreadable either way.");
        println!();
        println!("  y)    yes, wipe all {} first", Size(target.partition.sectors as u64));
        println!("  n)    no, just install");
        println!("  Esc)  back");

        match keyboard::wait_key() {
            Key::Char('y') => return Some(true),
            Key::Char('n') => return Some(false),
            Key::Escape => return None,
            _ => {}
        }
    }
}

/// Step 4: last chance to change your mind. `false` = go back.
fn confirm(drive: &Drive, target: &Target, wipe: bool, payload: &Payload) -> bool {
    loop {
        title_bar(format_args!(" kk OS installer  |  Step 4 of 4: confirm"));
        println!("  Disk:        {} {} ({})", drive.name(), drive.model(), Size(drive.sectors));
        if target.whole_disk {
            println!(
                "  Partition:   new partition 1, the whole disk ({})",
                Size(target.partition.sectors as u64)
            );
        } else {
            println!(
                "  Partition:   {} ({}, {})",
                target.index + 1,
                target.partition.kind_name(),
                Size(target.partition.sectors as u64)
            );
        }
        println!("  Wipe first:  {}", if wipe { "yes" } else { "no" });
        println!(
            "  Will write:  GRUB ({}) + the system ({})",
            Size(1 + payload.core_sectors()),
            Size(payload.system_sectors())
        );
        println!();

        vga::set_color(Color::Yellow, Color::Black);
        if target.whole_disk {
            println!("  Everything on this disk will be erased.");
        } else {
            println!("  Everything on partition {} will be erased.", target.index + 1);
            println!("  The disk's boot code is replaced too: other systems on this disk");
            println!("  won't boot from it until their bootloader is reinstalled.");
        }
        vga::set_color(Color::LightGray, Color::Black);
        println!();
        println!("  y)    install now");
        println!("  Esc)  back");

        match keyboard::wait_key() {
            Key::Char('y') => return true,
            Key::Escape => return false,
            _ => {}
        }
    }
}

/// Write everything to the disk. The MBR goes last: if anything fails
/// before that, the old partition table is still intact.
fn install(drive: &Drive, target: &Target, wipe: bool, payload: &Payload) -> Result<(), Problem> {
    title_bar(format_args!(" kk OS installer  |  installing"));
    let part = target.partition;
    let start = part.start as u64;

    // 1. Prepare the new MBR: the old table (or a new one) + GRUB's boot code.
    let mut sector = [0u8; SECTOR_SIZE];
    drive.read(0, &mut sector)?;
    let old = Mbr::from_bytes(sector);
    let was_gpt = old.is_gpt();
    let mut mbr = if target.whole_disk {
        let signature = if old.is_valid() && old.disk_signature() != 0 {
            old.disk_signature()
        } else {
            0x534f_594d // "MYOS"
        };
        let mut mbr = Mbr::empty(signature);
        mbr.set_partition(0, part);
        mbr
    } else {
        let mut mbr = old;
        mbr.set_partition(target.index, Partition { kind: PARTITION_TYPE, ..part });
        mbr.set_bootable(target.index);
        mbr
    };
    mbr.set_boot_code(payload.boot_img);
    mbr.bytes[BOOT_IMG_CORE_SECTOR..BOOT_IMG_CORE_SECTOR + 8].copy_from_slice(&CORE_IMG_LBA.to_le_bytes());

    // A GPT disk keeps a backup of its partition table in its last 33
    // sectors. Erase that too, or other tools may "repair" the old GPT later.
    if target.whole_disk && was_gpt {
        drive.write_zeros(drive.sectors - 33, 33)?;
    }

    // 2. Wipe the partition.
    if wipe {
        progress("Wiping partition", part.sectors as u64, |offset, count| {
            drive.write_zeros(start + offset, count)
        })?;
    }

    // 3. The system image. Its first sector gets the partition's start in the
    //    FAT "hidden sectors" field.
    let system = payload.system_img;
    let mut system_first = [0u8; SECTOR_SIZE];
    system_first.copy_from_slice(&system[..SECTOR_SIZE]);
    system_first[FAT_HIDDEN_SECTORS..FAT_HIDDEN_SECTORS + 4].copy_from_slice(&part.start.to_le_bytes());
    progress("Writing system", payload.system_sectors(), |offset, count| {
        if offset == 0 {
            drive.write(start, &system_first)?;
            drive.write(start + 1, sectors(system, 1, count - 1))
        } else {
            drive.write(start + offset, sectors(system, offset, count))
        }
    })?;

    // 4. GRUB's core.img right after the MBR. Its first sector tells GRUB
    //    where the rest of core.img is (the "blocklist").
    print!("  {:<18} ", "Writing GRUB");
    let core = payload.core_img;
    let mut core_first = [0u8; SECTOR_SIZE];
    core_first.copy_from_slice(&core[..SECTOR_SIZE]);
    let rest_start = CORE_IMG_LBA + 1;
    let rest_sectors = (payload.core_sectors() - 1) as u16;
    core_first[CORE_IMG_BLOCKLIST..CORE_IMG_BLOCKLIST + 8].copy_from_slice(&rest_start.to_le_bytes());
    core_first[CORE_IMG_BLOCKLIST + 8..CORE_IMG_BLOCKLIST + 10].copy_from_slice(&rest_sectors.to_le_bytes());
    drive.write(CORE_IMG_LBA, &core_first)?;
    write_padded(drive, rest_start, &core[SECTOR_SIZE..])?;

    // 5. The MBR, then make sure everything is really on the disk.
    drive.write(0, &mbr.bytes)?;
    drive.flush()?;
    println!("done");

    // 6. Read it all back and compare.
    print!("  {:<18} ", "Checking");
    verify(drive, 0, &mbr.bytes)?;
    verify(drive, CORE_IMG_LBA, &core_first)?;
    verify(drive, rest_start, &core[SECTOR_SIZE..])?;
    verify(drive, start, &system_first)?;
    verify(drive, start + 1, &system[SECTOR_SIZE..])?;
    println!("ok");
    Ok(())
}

fn finished() -> ! {
    println!();
    vga::set_color(Color::LightGreen, Color::Black);
    println!("Installation complete!");
    vga::set_color(Color::LightGray, Color::Black);
    println!();
    println!("Remove the installation ISO (or put the hard disk first in the");
    println!("boot order), then press Enter to restart.");
    while keyboard::wait_key() != Key::Enter {}
    keyboard::reboot()
}

fn fail(problem: Problem) -> ! {
    println!();
    vga::set_color(Color::White, Color::Red);
    println!("Installation failed: {problem}");
    vga::set_color(Color::LightGray, Color::Black);
    println!();
    println!("Press any key to restart.");
    keyboard::wait_key();
    keyboard::reboot()
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn sectors_for(bytes: usize) -> u64 {
    bytes.div_ceil(SECTOR_SIZE) as u64
}

/// `count` sectors of `data`, starting at sector `first`.
fn sectors(data: &[u8], first: u64, count: u64) -> &[u8] {
    let from = first as usize * SECTOR_SIZE;
    &data[from..from + count as usize * SECTOR_SIZE]
}

/// Write `data` starting at `lba`. If its length isn't a whole number of
/// sectors, the last sector is padded with zeros.
fn write_padded(drive: &Drive, lba: u64, data: &[u8]) -> Result<(), AtaError> {
    let whole = data.len() / SECTOR_SIZE * SECTOR_SIZE;
    drive.write(lba, &data[..whole])?;
    if whole < data.len() {
        let mut last = [0u8; SECTOR_SIZE];
        last[..data.len() - whole].copy_from_slice(&data[whole..]);
        drive.write(lba + (whole / SECTOR_SIZE) as u64, &last)?;
    }
    Ok(())
}

/// Read the disk back from `lba` and compare it with `expected`.
fn verify(drive: &Drive, lba: u64, expected: &[u8]) -> Result<(), Problem> {
    const CHUNK_SECTORS: usize = 16;
    let mut buf = [0u8; CHUNK_SECTORS * SECTOR_SIZE];
    for (i, chunk) in expected.chunks(buf.len()).enumerate() {
        let sectors = chunk.len().div_ceil(SECTOR_SIZE);
        let chunk_lba = lba + (i * CHUNK_SECTORS) as u64;
        drive.read(chunk_lba, &mut buf[..sectors * SECTOR_SIZE])?;
        if buf[..chunk.len()] != *chunk {
            let bad = (0..sectors)
                .find(|s| {
                    let range = s * SECTOR_SIZE..((s + 1) * SECTOR_SIZE).min(chunk.len());
                    buf[range.clone()] != chunk[range]
                })
                .unwrap_or(0);
            return Err(Problem::VerifyFailed(chunk_lba + bad as u64));
        }
    }
    Ok(())
}

/// Call `step(offset, count)` for `total` sectors, 1 MiB at a time, and draw
/// a progress bar while doing it.
fn progress(
    label: &str,
    total: u64,
    mut step: impl FnMut(u64, u64) -> Result<(), AtaError>,
) -> Result<(), AtaError> {
    const BAR_WIDTH: u64 = 40;
    const STEP_SECTORS: u64 = 2048; // 1 MiB
    print!("  {label:<18} [");
    let mut drawn = 0;
    let mut done = 0;
    while done < total {
        let count = (total - done).min(STEP_SECTORS);
        step(done, count)?;
        done += count;
        while drawn < done * BAR_WIDTH / total {
            print!("#");
            drawn += 1;
        }
    }
    while drawn < BAR_WIDTH {
        print!("#");
        drawn += 1;
    }
    println!("] done");
    Ok(())
}

/// Clear the screen and draw a full-width title bar.
fn title_bar(text: fmt::Arguments) {
    struct Counter(usize);
    impl fmt::Write for Counter {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            self.0 += s.len();
            Ok(())
        }
    }
    let mut counter = Counter(0);
    let _ = fmt::write(&mut counter, text);

    vga::clear_screen();
    vga::set_color(Color::White, Color::Blue);
    print!("{text}{:pad$}", "", pad = 80usize.saturating_sub(counter.0));
    vga::set_color(Color::LightGray, Color::Black);
    println!();
    println!();
}

/// Show a message in yellow and wait for a key.
fn notice(text: fmt::Arguments) {
    println!();
    vga::set_color(Color::Yellow, Color::Black);
    println!("{text}");
    vga::set_color(Color::LightGray, Color::Black);
    println!("Press any key.");
    keyboard::wait_key();
}

/// A size given in sectors, shown as KiB / MiB / GiB.
struct Size(u64);

impl fmt::Display for Size {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        const MIB: u64 = 1 << 20;
        const GIB: u64 = 1 << 30;
        let bytes = self.0 * SECTOR_SIZE as u64;
        if bytes >= GIB {
            write!(f, "{}.{} GiB", bytes / GIB, bytes % GIB * 10 / GIB)
        } else if bytes >= MIB {
            write!(f, "{} MiB", bytes / MIB)
        } else {
            write!(f, "{} KiB", bytes.div_ceil(1024))
        }
    }
}
