//! System settings, stored as text in /sysapps/kkos.conf:
//!
//!   # kkos OS settings
//!   clock.format=24h
//!   clock.seconds=on
//!   clock.date=on
//!   clock.utc_offset=+1
//!   clock.summer_time=eu
//!   bar.layout=on
//!   bar.caps=on
//!   bar.memory=on
//!   bar.uptime=on
//!   keyboard.layout=be
//!
//! The shell loads the file at boot, the settings menu (Windows key) changes
//! the values and saves the file again. You can also edit it by hand, or
//! ship your own defaults in rootfs/sysapps/kkos.conf.
//! Unknown lines are ignored; a missing line keeps its default.

use crate::fs::{FileSystem, ROOT};
use crate::keyboard::{self, Layout};
use crate::spinlock::SpinLock;
use alloc::format;
use alloc::string::String;

pub const PATH: &str = "/sysapps/kkos.conf";

pub const MIN_UTC_OFFSET: i8 = -12;
pub const MAX_UTC_OFFSET: i8 = 14;

#[derive(Clone, Copy)]
pub struct Settings {
    pub clock_24h: bool,
    pub clock_seconds: bool,
    pub clock_date: bool,
    /// hours added to the RTC's UTC time (+1 for Belgium in winter)
    pub utc_offset: i8,
    /// add one hour during EU summer time
    pub summer_time_eu: bool,
    pub show_layout: bool,
    pub show_caps: bool,
    pub show_memory: bool,
    pub show_uptime: bool,
}

/// Used when /sysapps/kkos.conf is missing or a line is missing from it.
const DEFAULTS: Settings = Settings {
    clock_24h: true,
    clock_seconds: true,
    clock_date: true,
    utc_offset: 0,
    summer_time_eu: false,
    show_layout: true,
    show_caps: true,
    show_memory: true,
    show_uptime: true,
};

static SETTINGS: SpinLock<Settings> = SpinLock::new(DEFAULTS);

/// A copy of the current settings.
pub fn get() -> Settings {
    *SETTINGS.lock()
}

pub fn set(settings: Settings) {
    *SETTINGS.lock() = settings;
}

/// Read /sysapps/kkos.conf (if it exists) and apply it.
pub fn load(fs: &FileSystem) {
    let Some(text) = fs
        .read_file(ROOT, PATH)
        .ok()
        .and_then(|data| core::str::from_utf8(data).ok())
    else {
        return;
    };

    let mut s = get();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        let (key, value) = (key.trim(), value.trim());
        let on = match value {
            "on" | "yes" | "true" => Some(true),
            "off" | "no" | "false" => Some(false),
            _ => None,
        };
        match key {
            "clock.format" => s.clock_24h = value != "12h",
            "clock.seconds" => s.clock_seconds = on.unwrap_or(s.clock_seconds),
            "clock.date" => s.clock_date = on.unwrap_or(s.clock_date),
            "clock.utc_offset" => {
                if let Ok(hours) = value.parse::<i8>() {
                    s.utc_offset = hours.clamp(MIN_UTC_OFFSET, MAX_UTC_OFFSET);
                }
            }
            "clock.summer_time" => s.summer_time_eu = value == "eu",
            "bar.layout" => s.show_layout = on.unwrap_or(s.show_layout),
            "bar.caps" => s.show_caps = on.unwrap_or(s.show_caps),
            "bar.memory" => s.show_memory = on.unwrap_or(s.show_memory),
            "bar.uptime" => s.show_uptime = on.unwrap_or(s.show_uptime),
            "keyboard.layout" => match value {
                "be" => keyboard::set_layout(Layout::BelgianAzerty),
                "us" => keyboard::set_layout(Layout::Us),
                _ => {}
            },
            _ => {} // unknown setting: ignore
        }
    }
    set(s);
}

/// Write the current settings to /sysapps/kkos.conf.
pub fn save(fs: &mut FileSystem) {
    let s = get();
    let on = |b: bool| if b { "on" } else { "off" };
    let text: String = format!(
        "# kkos OS settings (Windows key opens the settings menu)\n\
         clock.format={}\n\
         clock.seconds={}\n\
         clock.date={}\n\
         clock.utc_offset={:+}\n\
         clock.summer_time={}\n\
         bar.layout={}\n\
         bar.caps={}\n\
         bar.memory={}\n\
         bar.uptime={}\n\
         keyboard.layout={}\n",
        if s.clock_24h { "24h" } else { "12h" },
        on(s.clock_seconds),
        on(s.clock_date),
        s.utc_offset,
        if s.summer_time_eu { "eu" } else { "off" },
        on(s.show_layout),
        on(s.show_caps),
        on(s.show_memory),
        on(s.show_uptime),
        match keyboard::layout() {
            Layout::Us => "us",
            Layout::BelgianAzerty => "be",
        },
    );
    let _ = fs.create_dir_all(ROOT, "/etc");
    let _ = fs.write_file(ROOT, PATH, text.into_bytes());
}
