//! The kernel shell: shows a prompt, reads a line from the keyboard and runs
//! the command.
//!
//!   kkos@administrator: ~ =>  makedir projects
//!   kkos@administrator: ~ =>  cd projects
//!   kkos@administrator: ~/projects =>  createfile todo.txt write a filesystem
//!   kkos@administrator: ~/projects =>  ls
//!   todo.txt                        18 bytes
//!
//! Nothing about the system is hard-coded here: the files and directories
//! come from the initrd (built from the project's rootfs/ folder), and the
//! user name, home directory and hostname are read from /sysapps/userinfo and
//! /sysapps/hostname every time the prompt is shown. If /sysapps/hostname is
//! empty or missing, the machine gets a name made up at boot: KK_machine12345.

use crate::fs::{FileSystem, Inode, InodeId, ROOT};
use crate::initrd;
use crate::keyboard::{self, Key};
use crate::multiboot2::BootInfo;
use crate::vga::{self, Color};
use crate::{print, println};
use alloc::format;
use alloc::string::{String, ToString};
use crate::settings;
use crate::{bar, config};

const MAX_LINE: usize = 256;

/// boot.s only maps the first 1 GiB; the initrd must be loaded below that.
const MAPPED_MEMORY: usize = 1 << 30;

// Used when /sysapps/userinfo or /sysapps/hostname are missing.
const FALLBACK_USER: &str = "administrator";
const FALLBACK_HOME: &str = "/";
// Used when /sysapps/hostname is empty or missing: followed by a number made
// up at boot, e.g. KK_machine48213.
const HOSTNAME_PREFIX: &str = "KK_machine";

struct Shell {
    fs: FileSystem,
    /// the current directory
    cwd: InodeId,
    /// the hostname made up at boot, for when /sysapps/hostname has none
    machine_name: String,
}

/// Who and where we are, from the files in /sysapps.
struct Identity {
    user: String,
    home: String,
    hostname: String,
}

/// Load the initrd and start the shell. Never returns.
pub fn run(boot_info: &BootInfo) -> ! {
    let mut fs = FileSystem::new();
    match boot_info.module("initrd") {
        Some(module) if module.end <= MAPPED_MEMORY => match initrd::unpack(&mut fs, module.bytes()) {
            Ok(s) => {
                print!("initrd: {} files and {} directories ({} KiB)", s.files, s.dirs, s.bytes / 1024);
                if s.skipped > 0 {
                    print!(", {} skipped (names with spaces or odd characters)", s.skipped);
                }
                println!();
            }
            Err(error) => println!("initrd: {error}"),
        },
        Some(_) => println!("initrd: loaded above 1 GiB, outside the memory boot.s maps"),
        None => println!("No initrd loaded: starting with an empty filesystem."),
    }

    // The machine name is made up once, here: identity() runs every time the
    // prompt is shown, so making it up there would change it every command.
    let mut shell = Shell { fs, cwd: ROOT, machine_name: machine_name() };
    // Start in the user's home directory. If it doesn't exist yet, create it,
    // so whatever /sysapps/userinfo says just works.
    let home = shell.identity().home;
    if let Ok(id) = shell.fs.create_dir_all(ROOT, &home) {
        shell.cwd = id;
    }

    // Settings from /sysapps/kkos.conf: clock, bar items, keyboard layout.
    config::load(&shell.fs);
    bar::refresh();

    println!("Type `help` to see the commands.");
    loop {
        shell.print_prompt();
        let line = read_line(&mut shell.fs);
        shell.run_line(&line);
    }
}

/// A hostname for this boot: "KK_machine" and a 5-digit number.
fn machine_name() -> String {
    format!("{HOSTNAME_PREFIX}{:05}", random_u64() % 100_000)
}

/// A number that's different every boot. Not secure, but plenty for a name.
///
/// The `rand` crate can't help here: `rand::rng()` asks the operating system
/// for randomness, and this kernel *is* the operating system. So it reads the
/// CPU's timestamp counter (cycles since power-on), which never lands on the
/// same value twice at this point in the boot, and mixes its bits (the
/// SplitMix64 finaliser) so that close timestamps give very different numbers.
fn random_u64() -> u64 {
    let (low, high): (u32, u32);
    // SAFETY: rdtsc only reads the timestamp counter; it touches no memory.
    unsafe {
        core::arch::asm!("rdtsc", out("eax") low, out("edx") high, options(nomem, nostack, preserves_flags));
    }
    let mut x = (u64::from(high) << 32) | u64::from(low);
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

impl Shell {
    /// Read the user, home directory and hostname from /sysapps.
    ///
    /// /sysapps/hostname:  one line, e.g. "kkos"; empty or missing means the
    ///                 name made up at boot (KK_machine12345)
    /// /sysapps/userinfo:    one line per user, fields separated by ':'
    ///                 name:password:uid:gid:full name:home:shell
    ///                 e.g. "administrator:x:1000:1000:administrator:/home/administrator:/bin/sh"
    ///                 (the first user is the one that's logged in)
    fn identity(&self) -> Identity {
        let hostname = self
            .read_text("/sysapps/hostname")
            .and_then(|text| text.lines().next())
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(self.machine_name.as_str())
            .to_string();

        let userinfo_line = self
            .read_text("/sysapps/userinfo")
            .and_then(|text| text.lines().find(|line| !line.trim().is_empty() && !line.starts_with('#')));
        let mut fields = userinfo_line.unwrap_or("").split(':');
        let user = fields.next().filter(|u| !u.is_empty()).unwrap_or(FALLBACK_USER);
        let home = fields.nth(4).filter(|h| !h.is_empty()).unwrap_or(FALLBACK_HOME);

        Identity {
            user: user.to_string(),
            home: home.to_string(),
            hostname,
        }
    }

    /// A file's contents as text, if it exists and is valid UTF-8.
    fn read_text(&self, path: &str) -> Option<&str> {
        let data = self.fs.read_file(ROOT, path).ok()?;
        core::str::from_utf8(data).ok()
    }

    /// hostname@user {Directory} => {peramiter}
    fn print_prompt(&self) {
        let id = self.identity();
        let path = self.fs.path_of(self.cwd);
        vga::set_color(Color::LightGreen, Color::Black);
        print!("{}@{}", id.hostname, id.user);
        vga::set_color(Color::LightGray, Color::Black);
        print!(": ");
        vga::set_color(Color::LightBlue, Color::Black);
        print!("{}", shorten_home(&path, &id.home));
        vga::set_color(Color::LightGray, Color::Black);
        print!(" => ");
    }

    fn run_line(&mut self, line: &str) {
        let line = line.trim();
        let (command, args) = match line.split_once(' ') {
            Some((command, args)) => (command, args.trim()),
            None => (line, ""),
        };
        match command {
            "" => {}
            "help" => help(),
            "ls" => self.ls(args),
            "cd" => self.cd(args),
            "makedir" => self.makedir(args),
            "createfile" => self.createfile(args),
            "showcon" => self.showcon(args),
            "clear" => self.clear(),
            _ => println!("{command}: command not found (type `help`)"),
        }
    }

    /// "~" and "~/..." mean the home directory.
    fn expand(&self, path: &str) -> String {
        let home = self.identity().home;
        if path == "~" {
            home
        } else if let Some(rest) = path.strip_prefix("~/") {
            let mut full = home;
            if !full.ends_with('/') {
                full.push('/');
            }
            full.push_str(rest);
            full
        } else {
            path.to_string()
        }
    }

    /// ls [path]  -  list a directory (default: the current one)
    fn ls(&self, args: &str) {
        let path = self.expand(args.split_whitespace().next().unwrap_or("."));
        let id = match self.fs.resolve(self.cwd, &path) {
            Ok(id) => id,
            Err(error) => return println!("ls: {path}: {error}"),
        };
        match self.fs.inode(id) {
            Inode::File { data } => println!("{path}  ({} bytes)", data.len()),
            Inode::Dir { .. } => {
                let Ok(entries) = self.fs.list(id) else { return };
                for (name, child) in entries {
                    match self.fs.inode(child) {
                        Inode::Dir { .. } => {
                            vga::set_color(Color::LightBlue, Color::Black);
                            print!("{name}/");
                            vga::set_color(Color::LightGray, Color::Black);
                            println!();
                        }
                        Inode::File { data } => println!("{name:<30} {:>6} bytes", data.len()),
                    }
                }
            }
        }
    }

    /// cd [path]  -  change the current directory (default: home)
    fn cd(&mut self, args: &str) {
        let path = self.expand(args.split_whitespace().next().unwrap_or("~"));
        match self.fs.resolve(self.cwd, &path) {
            Ok(id) if self.fs.is_dir(id) => self.cwd = id,
            Ok(_) => println!("cd: {path}: Not a directory"),
            Err(error) => println!("cd: {path}: {error}"),
        }
    }

    /// makedir <name>...  -  make one or more directories
    fn makedir(&mut self, args: &str) {
        if args.is_empty() {
            return println!("usage: makedir <name>...");
        }
        for path in args.split_whitespace() {
            let path = self.expand(path);
            if let Err(error) = self.fs.create_dir(self.cwd, &path) {
                println!("makedir: {path}: {error}");
            }
        }
    }

    /// createfile <name> [text]  -  make a file, optionally with text in it
    fn createfile(&mut self, args: &str) {
        let (path, text) = match args.split_once(' ') {
            Some((path, text)) => (path, text.trim()),
            None => (args, ""),
        };
        if path.is_empty() {
            return println!("usage: createfile <name> [text]");
        }
        let path = self.expand(path);
        if let Err(error) = self.fs.create_file(self.cwd, &path, text.as_bytes().to_vec()) {
            println!("createfile: {path}: {error}");
        }
    }
    
    /// showcon <file>  -  show a file's contents, one screenful at a time
    fn showcon(&self, args: &str) {
        let Some(path) = args.split_whitespace().next() else {
            return println!("usage: showcon <file>");
        };
        let path = self.expand(path);
        let data = match self.fs.read_file(self.cwd, &path) {
            Ok(data) => data,
            Err(error) => return println!("showcon: {path}: {error}"),
        };
        let Ok(text) = core::str::from_utf8(data) else {
            return println!("showcon: {path}: not a text file ({} bytes)", data.len());
        };

        // The screen can't scroll back, so pause every screenful: the rows
        // below the bar, minus one for the command and one for "more".
        // A line longer than 80 characters takes several rows.
        let page_rows = vga::text_rows() - 2;
        const MORE: &str = "-- more: any key to go on, q to stop --";
        let mut rows_shown = 0;
        for line in text.lines() {
            let line = line.replace('\t', "    "); // VGA has no tab character
            let rows = line.len().div_ceil(vga::WIDTH).max(1);
            if rows_shown + rows > page_rows {
                print!("{MORE}");
                let key = keyboard::wait_key();
                for _ in 0..MORE.len() {
                    print!("\x08 \x08"); // erase the "more" line again
                }
                if matches!(key, Key::Char('q') | Key::Escape) {
                    return;
                }
                rows_shown = 0;
            }
            println!("{line}");
            rows_shown += rows;
        }
    }

    fn clear(&self) {
        vga::clear_screen();
    }
}

fn help() {
    println!("Commands:");
    println!("  ls [path]                  list a directory (default: here)");
    println!("  cd [path]                  go to a directory (default: home)");
    println!("  makedir <name>...          make directories");
    println!("  createfile <name> [text]   make a file, optionally with text in it");
    println!("  help                       show this list");
    println!("  showcon <file>             show a file's contents");
    println!("  clear                      clears screen");
    println!("  Paths: /usr/src (absolute), docs (relative), .. (up), ~ (home)");
    println!("  Press the Windows key for settings.");
}

/// Read one line from the keyboard, echoing it on screen.
/// Backspace deletes, Enter finishes. The Windows key opens the settings
/// menu, which saves its changes in `fs`.
fn read_line(fs: &mut FileSystem) -> String {
    let mut line = String::new();
    loop {
        match keyboard::wait_key() {
            Key::Enter => {
                println!();
                return line;
            }
            Key::Backspace => {
                if line.pop().is_some() {
                    print!("\x08 \x08"); // back, blank, back
                }
            }
            Key::Char(c) if line.len() < MAX_LINE => {
                line.push(c);
                print!("{c}");
            }
            // The Windows key opens the settings menu; when it closes, the
            // screen (and whatever was typed so far) comes back.
            Key::Super => settings::open(fs),
            _ => {}
        }
    }
}

/// Show the home directory as "~" in the prompt, like Linux shells do.
fn shorten_home(path: &str, home: &str) -> String {
    if home == "/" {
        return path.to_string();
    }
    if path == home {
        "~".to_string()
    } else if let Some(rest) = path.strip_prefix(home).filter(|rest| rest.starts_with('/')) {
        let mut short = "~".to_string();
        short.push_str(rest);
        short
    } else {
        path.to_string()
    }
}