//! System and process commands: uptime, df, whoami, hostname, date, sleep.

use oasis_types::error::{OasisError, Result};

use crate::interpreter::{CommandOutput, Environment};

// ---------------------------------------------------------------------------
// uptime
// ---------------------------------------------------------------------------

define_command!(
    UptimeCmd,
    "uptime",
    "Show system uptime",
    "uptime",
    "system",
    |_args, env| {
        if let Some(time) = env.time {
            let secs = time.uptime_secs()?;
            let days = secs / 86400;
            let hours = (secs % 86400) / 3600;
            let mins = (secs % 3600) / 60;
            let s = secs % 60;
            if days > 0 {
                Ok(CommandOutput::Text(format!(
                    "up {days} day(s), {hours:02}:{mins:02}:{s:02}"
                )))
            } else {
                Ok(CommandOutput::Text(format!(
                    "up {hours:02}:{mins:02}:{s:02}"
                )))
            }
        } else {
            Ok(CommandOutput::Text(
                "uptime: no time service available".to_string(),
            ))
        }
    }
);

// ---------------------------------------------------------------------------
// df
// ---------------------------------------------------------------------------

define_command!(
    DfCmd,
    "df",
    "Show VFS filesystem usage",
    "df",
    "system",
    |_args, env| {
        let (dirs, files, total_bytes) = count_vfs_recursive(env, "/", 0)?;
        let mut lines = Vec::new();
        lines.push("Filesystem      Files  Dirs  Size".to_string());
        lines.push(format!(
            "vfs             {files:>5}  {dirs:>4}  {total_bytes}B"
        ));
        Ok(CommandOutput::Text(lines.join("\n")))
    }
);

/// Maximum recursion depth for VFS traversal to prevent stack overflow.
const MAX_DEPTH: usize = 64;

fn count_vfs_recursive(
    env: &mut Environment<'_>,
    dir: &str,
    depth: usize,
) -> Result<(u32, u32, u64)> {
    if depth >= MAX_DEPTH {
        return Ok((0, 0, 0));
    }
    let entries = env.vfs.readdir(dir)?;
    let mut dirs = 0u32;
    let mut files = 0u32;
    let mut bytes = 0u64;
    for entry in &entries {
        let path = if dir == "/" {
            format!("/{}", entry.name)
        } else {
            format!("{}/{}", dir, entry.name)
        };
        if entry.kind == oasis_vfs::EntryKind::Directory {
            dirs += 1;
            let (d, f, b) = count_vfs_recursive(env, &path, depth + 1)?;
            dirs += d;
            files += f;
            bytes += b;
        } else {
            files += 1;
            bytes += entry.size;
        }
    }
    Ok((dirs, files, bytes))
}

// ---------------------------------------------------------------------------
// whoami / hostname (simple one-liner commands via macro)
// ---------------------------------------------------------------------------

define_command!(
    WhoamiCmd,
    "whoami",
    "Print current user name",
    "whoami",
    "system",
    |_args, _env| { Ok(CommandOutput::Text("oasis".to_string())) }
);

define_command!(
    HostnameCmd,
    "hostname",
    "Print system hostname",
    "hostname",
    "system",
    |_args, _env| { Ok(CommandOutput::Text("oasis-os".to_string())) }
);

// ---------------------------------------------------------------------------
// date
// ---------------------------------------------------------------------------

define_command!(
    DateCmd,
    "date",
    "Print the local date and time (-u: UTC)",
    DATE_USAGE,
    "system",
    |args, env| {
        let (utc, args) = match args {
            ["-u" | "--utc", rest @ ..] => (true, rest),
            _ => (false, args),
        };
        let format = match args {
            [] => None,
            [format] if format.starts_with('+') => Some(&format[1..]),
            _ => return Err(OasisError::Command(format!("usage: {DATE_USAGE}").into())),
        };
        let time = env
            .time
            .ok_or_else(|| OasisError::Command("date: no time service available".into()))?;
        let mut now = time.now()?;
        let mut offset = time.utc_offset_secs();
        if utc {
            now = now.shifted(-offset);
            offset = 0;
        }
        Ok(CommandOutput::Text(match format {
            Some(format) => format_date(format, &now, offset)?,
            None if utc => format!("{now} UTC"),
            None => now.to_string(),
        }))
    }
);

const DATE_USAGE: &str = "date [-u] [+<format>] \
    (%Y %m %d %H %M %S %F %T %a %A %b %B %j %y %I %p %s)";

const DAYS: [&str; 7] = [
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
];

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// Days from 1970-01-01 to the date (Gregorian).
fn days_since_epoch(year: u16, month: u8, day: u8) -> i64 {
    // Years counted from March, so the leap day is the last one.
    let y = i64::from(year) - i64::from(month <= 2);
    let m = (i64::from(month) + 9) % 12;
    365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + i64::from(day) - 1 - 719_468
}

/// `strftime`-style formatting. `t` is `offset` seconds ahead of UTC.
fn format_date(format: &str, t: &oasis_platform::SystemTime, offset: i32) -> Result<String> {
    let days = days_since_epoch(t.year, t.month, t.day);
    let day_name = DAYS[days.rem_euclid(7) as usize];
    let month_name = MONTHS[usize::from(t.month.clamp(1, 12)) - 1];
    let hour12 = (t.hour + 11) % 12 + 1;
    let mut out = String::new();
    let mut chars = format.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('Y') => out.push_str(&format!("{:04}", t.year)),
            Some('y') => out.push_str(&format!("{:02}", t.year % 100)),
            Some('m') => out.push_str(&format!("{:02}", t.month)),
            Some('d') => out.push_str(&format!("{:02}", t.day)),
            Some('e') => out.push_str(&format!("{:2}", t.day)),
            Some('H') => out.push_str(&format!("{:02}", t.hour)),
            Some('I') => out.push_str(&format!("{hour12:02}")),
            Some('M') => out.push_str(&format!("{:02}", t.minute)),
            Some('S') => out.push_str(&format!("{:02}", t.second)),
            Some('p') => out.push_str(if t.hour < 12 { "AM" } else { "PM" }),
            Some('F') => {
                out.push_str(&format!("{:04}-{:02}-{:02}", t.year, t.month, t.day));
            },
            Some('T') => {
                out.push_str(&format!("{:02}:{:02}:{:02}", t.hour, t.minute, t.second));
            },
            Some('R') => out.push_str(&format!("{:02}:{:02}", t.hour, t.minute)),
            Some('A') => out.push_str(day_name),
            Some('a') => out.push_str(&day_name[..3]),
            Some('B') => out.push_str(month_name),
            Some('b') => out.push_str(&month_name[..3]),
            Some('j') => {
                let day = days - days_since_epoch(t.year, 1, 1) + 1;
                out.push_str(&format!("{day:03}"));
            },
            Some('u') => out.push_str(&((days + 3).rem_euclid(7) + 1).to_string()),
            Some('s') => {
                let secs =
                    i64::from(t.hour) * 3600 + i64::from(t.minute) * 60 + i64::from(t.second);
                out.push_str(&(days * 86_400 + secs - i64::from(offset)).to_string());
            },
            Some('n') => out.push('\n'),
            Some('%') => out.push('%'),
            Some(other) => {
                return Err(OasisError::Command(
                    format!("date: %{other} is not supported\nusage: {DATE_USAGE}").into(),
                ));
            },
            None => out.push('%'),
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// sleep
// ---------------------------------------------------------------------------

define_command!(
    SleepCmd,
    "sleep",
    "Pause execution (simulated)",
    "sleep <seconds>",
    "system",
    |args, _env| {
        if args.is_empty() {
            return Err(OasisError::Command("usage: sleep <seconds>".into()));
        }
        let secs: f64 = args[0]
            .parse()
            .map_err(|_| OasisError::Command("invalid number".into()))?;
        // In a real system this would block; in VFS-only mode we just report.
        Ok(CommandOutput::Text(format!(
            "(slept {secs:.1}s -- simulated)"
        )))
    }
);

register_commands!(
    register_system_commands,
    [UptimeCmd, DfCmd, WhoamiCmd, HostnameCmd, DateCmd, SleepCmd,]
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::assert_text;
    use crate::{CommandOutput, CommandRegistry, Environment};
    use oasis_platform::{SystemTime, TimeService};
    use oasis_vfs::MemoryVfs;

    fn exec(reg: &CommandRegistry, vfs: &mut MemoryVfs, line: &str) -> Result<CommandOutput> {
        let mut env = Environment {
            cwd: "/".to_string(),
            vfs,
            power: None,
            time: None,
            usb: None,
            network: None,
            tls: None,
            stdin: None,
            stderr: String::new(),
        };
        reg.execute(line, &mut env)
    }

    #[test]
    fn whoami_returns_oasis() {
        let mut reg = CommandRegistry::new();
        register_system_commands(&mut reg);
        let mut vfs = MemoryVfs::new();
        assert_eq!(
            assert_text!(exec(&reg, &mut vfs, "whoami").unwrap()),
            "oasis"
        );
    }

    #[test]
    fn hostname_returns_oasis_os() {
        let mut reg = CommandRegistry::new();
        register_system_commands(&mut reg);
        let mut vfs = MemoryVfs::new();
        assert_eq!(
            assert_text!(exec(&reg, &mut vfs, "hostname").unwrap()),
            "oasis-os"
        );
    }

    #[test]
    fn uptime_no_service() {
        let mut reg = CommandRegistry::new();
        register_system_commands(&mut reg);
        let mut vfs = MemoryVfs::new();
        let s = assert_text!(exec(&reg, &mut vfs, "uptime").unwrap());
        assert!(s.contains("no time service"));
    }

    #[test]
    fn df_basic() {
        let mut reg = CommandRegistry::new();
        register_system_commands(&mut reg);
        let mut vfs = MemoryVfs::new();
        let s = assert_text!(exec(&reg, &mut vfs, "df").unwrap());
        assert!(s.contains("Filesystem"));
        assert!(s.contains("vfs"));
    }

    #[test]
    fn date_no_service() {
        let mut reg = CommandRegistry::new();
        register_system_commands(&mut reg);
        let mut vfs = MemoryVfs::new();
        let e = exec(&reg, &mut vfs, "date").unwrap_err();
        assert!(e.to_string().contains("no time service"));
    }

    #[test]
    fn date_formats() {
        let at = |year, month, day| oasis_platform::SystemTime {
            year,
            month,
            day,
            hour: 13,
            minute: 5,
            second: 9,
        };
        let f = |format: &str, t| format_date(format, &t, 0).unwrap();
        assert_eq!(f("%F %T", at(2026, 2, 3)), "2026-02-03 13:05:09");
        assert_eq!(f("%s", at(1970, 1, 1)), "47109");
        assert_eq!(f("%A %j", at(2024, 12, 31)), "Tuesday 366");
        assert_eq!(f("%a %b %e %I%p", at(2000, 2, 29)), "Tue Feb 29 01PM");
        assert!(format_date("%Q", &at(2000, 1, 1), 0).is_err());
    }

    #[test]
    fn date_is_local_and_utc_with_a_flag() {
        struct Berlin;
        impl TimeService for Berlin {
            fn now(&self) -> Result<SystemTime> {
                Ok(SystemTime::from_unix(1_735_689_600 + 1800))
            }
            fn utc_offset_secs(&self) -> i32 {
                3600
            }
            fn uptime_secs(&self) -> Result<u64> {
                Ok(0)
            }
        }
        let mut reg = CommandRegistry::new();
        register_system_commands(&mut reg);
        let mut vfs = MemoryVfs::new();
        let mut run = |line: &str| {
            let mut env = Environment {
                cwd: "/".to_string(),
                vfs: &mut vfs,
                power: None,
                time: Some(&Berlin),
                usb: None,
                network: None,
                tls: None,
                stdin: None,
                stderr: String::new(),
            };
            reg.execute(line, &mut env)
        };
        assert_eq!(assert_text!(run("date").unwrap()), "2025-01-01 00:30:00");
        let utc = assert_text!(run("date -u").unwrap());
        assert_eq!(utc, "2024-12-31 23:30:00 UTC");
        for line in ["date +%s", "date -u +%s"] {
            assert_eq!(assert_text!(run(line).unwrap()), "1735687800", "{line}");
        }
        assert_eq!(assert_text!(run("date +%H").unwrap()), "00");
        assert_eq!(assert_text!(run("date -u +%H").unwrap()), "23");
        assert!(run("date tomorrow").is_err());
    }

    #[test]
    fn sleep_simulated() {
        let mut reg = CommandRegistry::new();
        register_system_commands(&mut reg);
        let mut vfs = MemoryVfs::new();
        let s = assert_text!(exec(&reg, &mut vfs, "sleep 1").unwrap());
        assert!(s.contains("simulated"));
    }

    #[test]
    fn sleep_no_args() {
        let mut reg = CommandRegistry::new();
        register_system_commands(&mut reg);
        let mut vfs = MemoryVfs::new();
        assert!(exec(&reg, &mut vfs, "sleep").is_err());
    }
}
