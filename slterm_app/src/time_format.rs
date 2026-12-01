//! UTC 时间标签：用于稳定展示时间点，不做本地时区换算。

use std::time::{SystemTime, UNIX_EPOCH};

/// UTC 年月日；相对时间与绝对时间标签共用同一日历换算。
pub(crate) fn utc_date(time: SystemTime) -> (i64, u32, u32) {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    let days = seconds.div_euclid(86_400);
    civil_from_days(days)
}

/// `YYYY-MM-DD HH:MM:SSZ`；早于 UNIX 纪元按纪元展示。
pub(crate) fn utc_label(time: SystemTime) -> String {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let days = (seconds / 86_400) as i64;
    let remainder = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    let hour = remainder / 3_600;
    let minute = (remainder % 3_600) / 60;
    let second = remainder % 60;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}Z")
}

/// Howard Hinnant 的 civil_from_days 算法（1970-01-01 起的天数）。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

#[cfg(test)]
mod time_format_tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn utc_label_uses_fixed_calendar_and_clock_fields() {
        assert_eq!(utc_label(UNIX_EPOCH), "1970-01-01 00:00:00Z");
        assert_eq!(
            utc_label(UNIX_EPOCH + Duration::from_secs(1_795_953_600)),
            "2026-11-29 12:00:00Z"
        );
        assert_eq!(
            utc_label(UNIX_EPOCH + Duration::from_secs(1_795_953_600 + 3_661)),
            "2026-11-29 13:01:01Z"
        );
    }
}
