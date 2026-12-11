//! Time: the PC's real-time clock (RTC), calendar maths, time zones, uptime.
//!
//! The RTC is a small chip with its own battery that keeps counting even
//! when the PC is off. It sits behind two I/O ports:
//!   0x70  pick a register (bit 7 set = keep NMIs switched off)
//!   0x71  read that register
//! Registers: 0x00 seconds, 0x02 minutes, 0x04 hours, 0x07 day, 0x08 month,
//! 0x09 year (two digits), 0x0A status A (bit 7: busy updating),
//! 0x0B status B (bit 2: binary instead of BCD, bit 1: 24-hour mode).
//!
//! QEMU (and Proxmox) run the RTC on UTC, so the local time is the RTC time
//! plus the time zone offset, plus one hour in summer.

use crate::port::{inb, outb};
use core::sync::atomic::{AtomicI64, Ordering};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct DateTime {
    pub year: i64,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

/// RTC time (seconds since 1970) when `init` ran, for the uptime.
static BOOT_TIME: AtomicI64 = AtomicI64::new(0);

/// Remember the current time as the start of the uptime.
pub fn init() {
    BOOT_TIME.store(now_unix(), Ordering::Relaxed);
}

/// Seconds since `init`.
pub fn uptime_seconds() -> u64 {
    (now_unix() - BOOT_TIME.load(Ordering::Relaxed)).max(0) as u64
}

// ---- Reading the RTC -------------------------------------------------------

fn cmos(register: u8) -> u8 {
    // SAFETY: the standard CMOS/RTC ports; reading a register changes nothing.
    unsafe {
        outb(0x70, 0x80 | register);
        inb(0x71)
    }
}

/// The raw seconds register. Cheap: used to notice when a second has passed.
pub fn rtc_second_raw() -> u8 {
    cmos(0x00)
}

/// The current date and time as the RTC has it (UTC in QEMU/Proxmox).
pub fn read_rtc() -> DateTime {
    // The RTC updates itself once per second, and a read in the middle of
    // that could mix old and new values. So: wait until it's not updating,
    // and read twice until both reads agree.
    let read = || {
        while cmos(0x0a) & 0x80 != 0 {
            core::hint::spin_loop();
        }
        [cmos(0x00), cmos(0x02), cmos(0x04), cmos(0x07), cmos(0x08), cmos(0x09)]
    };
    let mut values = read();
    loop {
        let again = read();
        if again == values {
            break;
        }
        values = again;
    }
    let [second, minute, hour, day, month, year] = values;

    let status_b = cmos(0x0b);
    let bcd = status_b & 0x04 == 0; // BCD: 0x59 means 59
    let twelve_hour = status_b & 0x02 == 0;
    let decode = |v: u8| if bcd { (v & 0x0f) + (v >> 4) * 10 } else { v };

    let pm = hour & 0x80 != 0;
    let mut hour = decode(hour & 0x7f);
    if twelve_hour {
        hour %= 12;
        if pm {
            hour += 12;
        }
    }

    DateTime {
        year: 2000 + decode(year) as i64, // the RTC only has two digits
        month: decode(month),
        day: decode(day),
        hour,
        minute: decode(minute),
        second: decode(second),
    }
}

/// Seconds since 1970-01-01 00:00 UTC ("Unix time"), from the RTC.
pub fn now_unix() -> i64 {
    to_unix(&read_rtc())
}

// ---- Calendar maths ----------------------------------------------------------

pub fn to_unix(t: &DateTime) -> i64 {
    days_from_civil(t.year, t.month as i64, t.day as i64) * 86_400
        + t.hour as i64 * 3600
        + t.minute as i64 * 60
        + t.second as i64
}

pub fn from_unix(seconds: i64) -> DateTime {
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    DateTime {
        year,
        month: month as u8,
        day: day as u8,
        hour: (rest / 3600) as u8,
        minute: (rest % 3600 / 60) as u8,
        second: (rest % 60) as u8,
    }
}

/// Days since 1970-01-01 for a calendar date (Howard Hinnant's algorithm:
/// it counts in 400-year cycles with the year starting in March, so the
/// leap day falls at the end).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = (if year >= 0 { year } else { year - 399 }) / 400;
    let year_of_era = year - era * 400;
    let month_from_march = (month + 9) % 12;
    let day_of_year = (153 * month_from_march + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The reverse: days since 1970-01-01 -> (year, month, day).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = (if days >= 0 { days } else { days - 146_096 }) / 146_097;
    let day_of_era = days - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = if month_from_march < 10 { month_from_march + 3 } else { month_from_march - 9 };
    let year = year_of_era + era * 400 + if month <= 2 { 1 } else { 0 };
    (year, month, day)
}

/// 0 = Sunday, 1 = Monday ... 6 = Saturday. (1970-01-01 was a Thursday.)
pub fn weekday(days_since_1970: i64) -> i64 {
    (days_since_1970 + 4).rem_euclid(7)
}

/// EU summer time: from the last Sunday of March, 01:00 UTC, to the last
/// Sunday of October, 01:00 UTC.
pub fn eu_summer_time(unix_utc: i64) -> bool {
    let (year, _, _) = civil_from_days(unix_utc.div_euclid(86_400));
    let last_sunday = |month: i64| {
        let day31 = days_from_civil(year, month, 31); // March and October have 31 days
        day31 - weekday(day31)
    };
    let start = last_sunday(3) * 86_400 + 3600;
    let end = last_sunday(10) * 86_400 + 3600;
    unix_utc >= start && unix_utc < end
}

/// Local time: UTC + offset hours (+ 1 hour during EU summer time).
pub fn local_time(utc_offset_hours: i8, eu_summer: bool) -> DateTime {
    let utc = now_unix();
    let mut local = utc + utc_offset_hours as i64 * 3600;
    if eu_summer && eu_summer_time(utc) {
        local += 3600;
    }
    from_unix(local)
}
