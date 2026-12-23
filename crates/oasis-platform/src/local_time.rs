//! The system's time zone.

/// Seconds to add to UTC for the local time at Unix time `unix_secs`, in the
/// system's time zone and with its daylight saving at that time. 0 where the
/// system is not known to have one (the PSP).
pub fn local_offset_secs(unix_secs: u64) -> i32 {
    imp::local_offset_secs(unix_secs).unwrap_or(0)
}

#[cfg(windows)]
mod imp {
    use crate::SystemTime;

    /// `SYSTEMTIME`.
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct WinTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SystemTimeToTzSpecificLocalTime(
            zone: *const core::ffi::c_void,
            utc: *const WinTime,
            local: *mut WinTime,
        ) -> i32;
    }

    pub(super) fn local_offset_secs(unix_secs: u64) -> Option<i32> {
        let t = SystemTime::from_unix(unix_secs);
        let utc = WinTime {
            year: t.year,
            month: t.month.into(),
            day: t.day.into(),
            hour: t.hour.into(),
            minute: t.minute.into(),
            second: t.second.into(),
            ..WinTime::default()
        };
        let mut local = WinTime::default();
        // SAFETY: a null zone means the current one; `utc` and `local` are
        // live `SYSTEMTIME`s, `local` writable.
        let ok = unsafe { SystemTimeToTzSpecificLocalTime(core::ptr::null(), &utc, &mut local) };
        if ok == 0 {
            return None;
        }
        let local = SystemTime {
            year: local.year,
            month: local.month as u8,
            day: local.day as u8,
            hour: local.hour as u8,
            minute: local.minute as u8,
            second: local.second as u8,
        };
        i32::try_from(local.to_unix() as i64 - unix_secs as i64).ok()
    }
}

#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd"
))]
mod imp {
    use core::ffi::{c_char, c_int, c_long};

    /// `struct tm` of the C libraries of these systems.
    #[repr(C)]
    struct Tm {
        /// `tm_sec` to `tm_isdst`.
        fields: [c_int; 9],
        gmtoff: c_long,
        zone: *const c_char,
    }

    /// `time_t`, which is as wide as `long` on all of them but for musl on
    /// 32-bit machines.
    #[cfg(not(all(target_env = "musl", target_pointer_width = "32")))]
    type TimeT = c_long;
    #[cfg(all(target_env = "musl", target_pointer_width = "32"))]
    type TimeT = i64;

    // `std` links the C library.
    unsafe extern "C" {
        fn tzset();
        fn localtime_r(time: *const TimeT, result: *mut Tm) -> *mut Tm;
    }

    pub(super) fn local_offset_secs(unix_secs: u64) -> Option<i32> {
        let time = TimeT::try_from(unix_secs).ok()?;
        let mut tm = Tm {
            fields: [0; 9],
            gmtoff: 0,
            zone: core::ptr::null(),
        };
        // SAFETY: `time` and `tm` are live and of the types the C library
        // uses, `tm` writable. (`localtime_r` need not read the zone itself,
        // hence `tzset`.)
        let ok = unsafe {
            tzset();
            !localtime_r(&time, &mut tm).is_null()
        };
        ok.then_some(tm.gmtoff as i32)
    }
}

#[cfg(target_arch = "wasm32")]
mod imp {
    pub(super) fn local_offset_secs(unix_secs: u64) -> Option<i32> {
        let date = js_sys::Date::new_0();
        date.set_time(unix_secs as f64 * 1000.0);
        // In minutes, and the other way round: how far UTC is ahead.
        Some((date.get_timezone_offset() * -60.0) as i32)
    }
}

#[cfg(not(any(
    windows,
    target_arch = "wasm32",
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd"
)))]
mod imp {
    pub(super) fn local_offset_secs(_unix_secs: u64) -> Option<i32> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever the zone of the machine: real ones are within 14 hours of
    /// UTC, on whole quarters of an hour.
    #[test]
    fn the_offset_is_one_a_time_zone_can_have() {
        for month in 0..24 {
            let offset = local_offset_secs(1_750_000_000 + month * 30 * 86_400);
            assert!(offset.abs() <= 14 * 3600, "{offset}");
            assert_eq!(offset % 900, 0, "{offset}");
        }
    }
}
