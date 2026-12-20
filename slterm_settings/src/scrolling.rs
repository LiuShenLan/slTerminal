//! 回滚行数与滚速:档位白名单 + 归一钳制。
//!
//! 「档位约束 + 归一钳制」是数值键的通用模式:白名单外的手改值一律回
//! 默认,防手改出 1 行或一千万行的文件炸终端。

/// 新建终端的可选历史容量;已有会话不受该键影响。
pub const SCROLLBACK_VALUES: [usize; 7] = [1000, 2000, 5000, 10000, 20000, 50000, 100000];
/// 默认随上游一万行(实测后再经设置键评估)。
pub const DEFAULT_SCROLLBACK_LINES: usize = 10_000;
pub const DEFAULT_SCROLL_SPEED: f32 = 1.0;
pub const MIN_SCROLL_SPEED: f32 = 0.25;
pub const MAX_SCROLL_SPEED: f32 = 4.0;
pub const SCROLL_SPEED_STEP: f32 = 0.25;

/// 非有限/越界 → 默认 1.0;界内钳到 [0.25, 4.0]。
pub fn normalize_scroll_speed(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_SCROLL_SPEED, MAX_SCROLL_SPEED)
    } else {
        DEFAULT_SCROLL_SPEED
    }
}

#[cfg(test)]
mod scrolling_tests {
    use super::*;

    #[test]
    fn whitelist_boundaries_accept_exactly_the_seven_steps() {
        let registry = crate::SettingsRegistry::new();
        assert_eq!(SCROLLBACK_VALUES.len(), 7);
        for value in SCROLLBACK_VALUES {
            assert_eq!(
                registry.validate("scrollback_lines", &crate::json::Value::from(value)),
                Some(true)
            );
        }
        for value in [0, 999, 1001, 200_000, usize::MAX] {
            assert_eq!(
                registry.validate("scrollback_lines", &crate::json::Value::from(value)),
                Some(false),
                "{value}"
            );
        }
        assert_eq!(
            crate::RawSettings::default().usize_or_default("scrollback_lines"),
            DEFAULT_SCROLLBACK_LINES
        );
    }

    #[test]
    fn scroll_speed_validator_matches_runtime_band() {
        let registry = crate::SettingsRegistry::new();
        for good in [0.25, 1.0, 4.0] {
            assert_eq!(
                registry.validate("scroll_speed", &crate::json::Value::from(good)),
                Some(true),
                "{good}"
            );
        }
        for bad in [0.24, 4.01, 99.0, 1e300, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(
                registry.validate("scroll_speed", &crate::json::Value::from(bad)),
                Some(false),
                "{bad}"
            );
        }
        let raw = crate::RawSettings::default()
            .with_updates(&[("scroll_speed", crate::json::Value::from(99.0))]);
        assert_eq!(raw.f32("scroll_speed"), None);
    }

    #[test]
    fn scroll_speed_clamps_and_rejects_nonfinite_values() {
        assert_eq!(normalize_scroll_speed(0.25), 0.25);
        assert_eq!(normalize_scroll_speed(1.75), 1.75);
        assert_eq!(normalize_scroll_speed(4.0), 4.0);
        assert_eq!(normalize_scroll_speed(-1.0), MIN_SCROLL_SPEED);
        assert_eq!(normalize_scroll_speed(99.0), MAX_SCROLL_SPEED);
        assert_eq!(normalize_scroll_speed(f32::NAN), DEFAULT_SCROLL_SPEED);
        assert_eq!(normalize_scroll_speed(f32::INFINITY), DEFAULT_SCROLL_SPEED);
    }
}
