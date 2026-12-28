//! Converts UTC seconds to the computer's local time zone.

use std::time::{SystemTime, UNIX_EPOCH};

pub fn unix_secs(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => after.as_secs() as i64,
        Err(before) => -(before.duration().as_secs() as i64),
    }
}

/// Local wall-clock time as seconds since the epoch.
pub fn local_secs(time: SystemTime) -> i64 {
    let utc = unix_secs(time);
    to_local(utc).unwrap_or(utc)
}

#[cfg(target_os = "linux")]
fn to_local(utc: i64) -> Option<i64> {
    use std::ffi::{c_char, c_int, c_long};

    #[repr(C)]
    struct Tm {
        fields: [c_int; 9],
        gmtoff: c_long,
        zone: *const c_char,
    }

    unsafe extern "C" {
        fn localtime_r(time: *const i64, out: *mut Tm) -> *mut Tm;
    }

    let mut tm = Tm {
        fields: [0; 9],
        gmtoff: 0,
        zone: std::ptr::null(),
    };
    // SAFETY: both pointers are valid and `Tm` matches the 64-bit glibc and musl layout.
    let ok = unsafe { !localtime_r(&utc, &mut tm).is_null() };
    ok.then(|| utc + tm.gmtoff)
}

#[cfg(windows)]
fn to_local(utc: i64) -> Option<i64> {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{
        FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime,
    };

    const EPOCH_TICKS: i64 = 116_444_736_000_000_000;
    let ticks = utc.checked_mul(10_000_000)?.checked_add(EPOCH_TICKS)? as u64;
    let utc_file = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc_system = SYSTEMTIME::default();
    let mut local_system = SYSTEMTIME::default();
    let mut local_file = FILETIME::default();
    // SAFETY: every pointer refers to a live local structure of the expected type.
    unsafe {
        FileTimeToSystemTime(&utc_file, &mut utc_system).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &utc_system, &mut local_system).ok()?;
        SystemTimeToFileTime(&local_system, &mut local_file).ok()?;
    }
    let local = (i64::from(local_file.dwHighDateTime) << 32) | i64::from(local_file.dwLowDateTime);
    Some((local - EPOCH_TICKS) / 10_000_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_time_is_within_a_time_zone_of_utc() {
        let now = SystemTime::now();
        let shift = local_secs(now) - unix_secs(now);
        assert!(shift.abs() <= 14 * 3600, "{shift}");
        assert_eq!(shift % 900, 0);
    }
}
