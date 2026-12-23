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
    "date [-u]",
    "system",
    |args, env| {
        let utc = match args {
            [] => false,
            ["-u" | "--utc"] => true,
            _ => return Err(OasisError::Command("usage: date [-u]".into())),
        };
        if let Some(time) = env.time {
            let now = time.now()?;
            Ok(CommandOutput::Text(if utc {
                format!("{} UTC", now.shifted(-time.utc_offset_secs()))
            } else {
                now.to_string()
            }))
        } else {
            Ok(CommandOutput::Text(
                "date: no time service available".to_string(),
            ))
        }
    }
);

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
        let s = assert_text!(exec(&reg, &mut vfs, "date").unwrap());
        assert!(s.contains("no time service"));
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
