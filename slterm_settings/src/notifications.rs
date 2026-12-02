//! 应用内通知卡片存活时长,独立于投递与审批通道。

use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NotificationDuration {
    /// 不覆盖:保留各调用方原有存活时长(Default 是不覆盖而非具体秒数)。
    #[default]
    Default,
    /// 平台短档（Windows toast short）。
    Short,
    /// 平台长档（Windows toast long）；不是应用内提示的常驻语义。
    Long,
}

impl NotificationDuration {
    pub const ALL: [Self; 3] = [Self::Default, Self::Short, Self::Long];
    pub const VALUES: [&'static str; 3] = ["default", "short", "long"];

    /// 旧持久值按平台能力迁移：5／10 秒落到短档，30／90 秒与常驻落到长档。
    pub fn from_settings(value: &str) -> Option<Self> {
        match value.trim() {
            value if value.eq_ignore_ascii_case("default") => Some(Self::Default),
            value if value.eq_ignore_ascii_case("short") => Some(Self::Short),
            value if value.eq_ignore_ascii_case("long") => Some(Self::Long),
            "5" | "10" => Some(Self::Short),
            "30" | "90" => Some(Self::Long),
            value if value.eq_ignore_ascii_case("persistent") => Some(Self::Long),
            _ => None,
        }
    }

    pub fn settings_value(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Short => "short",
            Self::Long => "long",
        }
    }

    /// `None` 表示原本常驻(如更新操作卡),Default 档透传调用方原时长。
    pub fn timeout(self, default: Option<Duration>) -> Option<Duration> {
        match self {
            Self::Default => default,
            Self::Short => Some(Duration::from_secs(7)),
            Self::Long => Some(Duration::from_secs(25)),
        }
    }
}

#[cfg(test)]
mod notification_duration_tests {
    use super::*;

    #[test]
    fn every_duration_round_trips_and_timeout_semantics_hold() {
        for (duration, value) in NotificationDuration::ALL
            .into_iter()
            .zip(NotificationDuration::VALUES)
        {
            assert_eq!(duration.settings_value(), value);
            assert_eq!(NotificationDuration::from_settings(value), Some(duration));
        }
        assert_eq!(
            NotificationDuration::Short.timeout(None),
            Some(Duration::from_secs(7))
        );
        assert_eq!(
            NotificationDuration::Long.timeout(None),
            Some(Duration::from_secs(25))
        );
        // Default = 不覆盖:透传每种通知各自的原存活时长。
        for default in [
            Some(Duration::from_secs(5)),
            Some(Duration::from_secs(90)),
            None,
        ] {
            assert_eq!(NotificationDuration::Default.timeout(default), default);
        }
    }

    #[test]
    fn legacy_second_values_migrate_to_the_nearest_platform_bucket() {
        for value in ["5", "10"] {
            assert_eq!(
                NotificationDuration::from_settings(value),
                Some(NotificationDuration::Short),
                "{value}"
            );
        }
        for value in ["30", "90", "PERSISTENT", " persistent "] {
            assert_eq!(
                NotificationDuration::from_settings(value),
                Some(NotificationDuration::Long),
                "{value}"
            );
        }
    }

    #[test]
    fn invalid_values_are_rejected_so_the_caller_falls_back_to_default() {
        for value in ["", "invalid", "-1", "0", "1", "999999999999999999999"] {
            assert_eq!(NotificationDuration::from_settings(value), None, "{value}");
        }
    }
}
