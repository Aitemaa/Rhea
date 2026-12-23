//! Dependency-free UTC timestamps for file names and logs.

use std::time::{SystemTime, UNIX_EPOCH};

fn now_parts() -> (i64, u32, u32, u64, u32) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let (y, mo, d) = civil_from_days((now.as_secs() / 86_400) as i64);
    (y, mo, d, now.as_secs() % 86_400, now.subsec_millis())
}

/// `YYYY-MM-DD_HH-MM-SS` in UTC, sortable and safe in file names.
pub fn timestamp_slug() -> String {
    let (y, mo, d, tod, _) = now_parts();
    let (h, m, s) = (tod / 3600, (tod % 3600) / 60, tod % 60);
    format!("{y:04}-{mo:02}-{d:02}_{h:02}-{m:02}-{s:02}")
}

/// `HH:MM:SS.mmm` in UTC.
pub fn time_of_day() -> String {
    let (_, _, _, tod, ms) = now_parts();
    let (h, m, s) = (tod / 3600, (tod % 3600) / 60, tod % 60);
    format!("{h:02}:{m:02}:{s:02}.{ms:03}")
}

/// Howard Hinnant's civil-from-days algorithm (zero external date crates).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates_are_correct_around_leap_days() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
        assert_eq!(civil_from_days(20_810), (2026, 12, 23));
    }
}
