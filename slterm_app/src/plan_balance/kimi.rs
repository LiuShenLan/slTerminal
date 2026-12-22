//! Kimi 用量响应解析(2026-08 实测口径):双时间窗与配额耗尽冻结态。
//!
//! 实证红线:
//! - 5h 窗数值承载于 `limits[i].detail` 内层(外层无),7d 窗为顶层 `usage`;
//! - `remaining` 恒在、`used` 可缺;数值字段按字符串解析;
//! - 展示口径 = 已用百分比:used 优先、remaining 换算回退;
//! - `totalQuota` 无 used 字段(实测可为空对象);非冻结时任一窗口解析失败
//!   → 整体 Err(全有或全无,防窗口重置瞬间 5h 段丢失)。

use super::{PlanBalanceInfo, WindowInfo, WindowsInfo};
use crate::error::AppError;

/// 已用百分比(用户偏好展示已用量):used 优先(used/limit×100),
/// remaining 换算回退((limit-remaining)/limit×100);数值字段为字符串(实证口径),
/// limit 缺失/为 0/不可解析 → None(该窗口失败)。
/// 实证(2026-08 实测 + 社区审计):remaining 恒在、used 可缺——used 优先下,
/// remaining 恒在保证换算回退必成功;used 不可解析等同缺失(落换算回退)。
fn parse_finite(value: &str) -> Option<f64> {
    value
        .parse::<f64>()
        .ok()
        .filter(|number| number.is_finite())
}

fn used_percent(used: Option<&str>, remaining: Option<&str>, limit: Option<&str>) -> Option<u8> {
    let limit = parse_finite(limit?)?;
    if limit <= 0.0 {
        return None;
    }
    if let Some(used) = used.and_then(parse_finite) {
        let percent = (used / limit * 100.0).round().clamp(0.0, 100.0);
        return percent.is_finite().then_some(percent as u8);
    }
    let remaining = parse_finite(remaining?)?;
    let percent = ((limit - remaining) / limit * 100.0)
        .round()
        .clamp(0.0, 100.0);
    percent.is_finite().then_some(percent as u8)
}

/// 单窗口解析:detail 内 used/limit/remaining/resetTime 直接取值(实证:5h 窗
/// 数值承载于 limits[i].detail 内层,7d 窗为顶层 usage——两者均直接含 resetTime)。
fn parse_window(detail: &serde_json::Value) -> Result<WindowInfo, AppError> {
    let percent = used_percent(
        detail.get("used").and_then(|value| value.as_str()),
        detail.get("remaining").and_then(|value| value.as_str()),
        detail.get("limit").and_then(|value| value.as_str()),
    )
    .ok_or(AppError::Unknown("kimi 窗口 used/remaining/limit 解析失败"))?;
    let resets_at = detail
        .get("resetTime")
        .and_then(|value| value.as_str())
        .map(|value| value.to_string());
    Ok(WindowInfo {
        used_percent: percent,
        resets_at,
    })
}

/// 响应解析(纯函数,罐装 JSON 可测;全有或全无):
/// 1. frozen(实证口径):totalQuota.remaining 数值 ≤ 0 → 配额耗尽冻结
///    (不要求窗口解析成功,windows=None);
/// 2. 5h 窗:limits[] 中 window.duration==300 && window.timeUnit=="TIME_UNIT_MINUTE"
///    优先,否则 limits[0];limits 空 → 失败;数值读取 limits[i].detail 内层;
/// 3. 7d 窗:顶层 usage 字段;
/// 4. 非触顶时任一窗口失败 → 整体 Err。
pub(crate) fn parse_kimi_usages(body: &serde_json::Value) -> Result<PlanBalanceInfo, AppError> {
    // totalQuota 缺失/为空对象(实测形态)/remaining 非数字或非 0 → 未冻结
    let frozen = body
        .get("totalQuota")
        .and_then(|quota| quota.get("remaining"))
        .and_then(|value| value.as_str())
        .and_then(parse_finite)
        .is_some_and(|remaining| remaining <= 0.0);
    if frozen {
        return Ok(PlanBalanceInfo {
            frozen: true,
            amount: None,
            windows: None,
        });
    }
    let limits = body
        .get("limits")
        .and_then(|value| value.as_array())
        .ok_or(AppError::Unknown("kimi 响应缺 limits"))?;
    let five_hour_entry = limits
        .iter()
        .find(|limit| {
            limit
                .get("window")
                .and_then(|window| window.get("duration"))
                .and_then(|duration| duration.as_u64())
                == Some(300)
                && limit
                    .get("window")
                    .and_then(|window| window.get("timeUnit"))
                    .and_then(|unit| unit.as_str())
                    == Some("TIME_UNIT_MINUTE")
        })
        .or_else(|| limits.first())
        .ok_or(AppError::Unknown("kimi 响应 limits 为空"))?;
    // 数值承载于 detail 内层(实证:limits[i].detail 含 limit/used/remaining/resetTime)
    let detail = five_hour_entry
        .get("detail")
        .ok_or(AppError::Unknown("kimi 响应窗口缺 detail"))?;
    let five_hour = parse_window(detail)?;
    let usage = body
        .get("usage")
        .ok_or(AppError::Unknown("kimi 响应缺 usage"))?;
    let seven_day = parse_window(usage)?;
    Ok(PlanBalanceInfo {
        frozen: false,
        amount: None,
        windows: Some(WindowsInfo {
            five_hour,
            seven_day,
        }),
    })
}

#[cfg(test)]
mod kimi_tests {
    use super::*;

    fn parse(json: &str) -> Result<PlanBalanceInfo, AppError> {
        parse_kimi_usages(&serde_json::from_str(json).expect("合法 JSON 夹具"))
    }

    /// 双窗正常(真实响应数字,已用口径):5h 1%(used 1/100)、7d 23%(used 23/100)。
    #[test]
    fn parse_ok_both_windows() {
        let json = r#"{
            "usage": {"limit": "100", "used": "23", "remaining": "77", "resetTime": "2026-09-04T00:18:45Z"},
            "limits": [
                {"window": {"duration": 300, "timeUnit": "TIME_UNIT_MINUTE"},
                 "detail": {"limit": "100", "used": "1", "remaining": "99", "resetTime": "2026-08-28T22:18:45Z"}}
            ],
            "totalQuota": {"limit": "100", "remaining": "99"}
        }"#;
        let outcome = parse(json).expect("应解析成功");
        assert!(!outcome.frozen);
        let windows = outcome.windows.expect("双窗应存在");
        assert_eq!(windows.five_hour.used_percent, 1, "5h 窗 used 直读:1/100");
        assert_eq!(
            windows.five_hour.resets_at.as_deref(),
            Some("2026-08-28T22:18:45Z")
        );
        assert_eq!(windows.seven_day.used_percent, 23, "7d 窗 used 直读:23/100");
        assert_eq!(
            windows.seven_day.resets_at.as_deref(),
            Some("2026-09-04T00:18:45Z")
        );
    }

    /// used 与 remaining 并存且不一致 → used 直读(矛盾夹具即防回归探针:
    /// 若改回 remaining 优先,本用例立即失败)。
    #[test]
    fn parse_used_preferred_over_remaining() {
        let json = r#"{
            "usage": {"limit": "100", "used": "99", "remaining": "50"},
            "limits": [
                {"window": {"duration": 300, "timeUnit": "TIME_UNIT_MINUTE"},
                 "detail": {"limit": "100", "used": "99", "remaining": "50"}}
            ]
        }"#;
        let windows = parse(json).expect("应解析成功").windows.expect("双窗");
        assert_eq!(
            windows.five_hour.used_percent, 99,
            "应取 used 直读而非 remaining"
        );
        assert_eq!(windows.seven_day.used_percent, 99);
    }

    /// used 与 remaining 均缺失 → 窗口失败 → 整体 Err。
    #[test]
    fn parse_missing_used_and_remaining_errors() {
        let json = r#"{
            "usage": {"limit": "100"},
            "limits": [
                {"window": {"duration": 300, "timeUnit": "TIME_UNIT_MINUTE"},
                 "detail": {"limit": "100"}}
            ]
        }"#;
        let error = parse(json).expect_err("窗口应失败");
        assert!(error.to_string().contains("used/remaining/limit 解析失败"));
    }

    /// 5h limit="0" → 该窗口解析失败 → 整体 Err(防 5h 段丢失)。
    #[test]
    fn parse_zero_limit_five_hour_errors() {
        let json = r#"{
            "usage": {"limit": "100", "remaining": "50"},
            "limits": [
                {"window": {"duration": 300, "timeUnit": "TIME_UNIT_MINUTE"},
                 "detail": {"limit": "0", "used": "1", "remaining": "1"}}
            ]
        }"#;
        let error = parse(json).expect_err("零 limit 应失败");
        assert!(error.to_string().contains("used/remaining/limit 解析失败"));
    }

    /// 冻结:totalQuota.remaining="0" → frozen=true,窗口缺失仍 Ok。
    #[test]
    fn parse_frozen_when_total_quota_remaining_zero() {
        let json = r#"{"totalQuota": {"limit": "100", "remaining": "0"}}"#;
        let outcome = parse(json).expect("冻结态应成功");
        assert!(outcome.frozen);
        assert!(outcome.amount.is_none());
        assert!(outcome.windows.is_none());
    }

    /// used>limit(无 remaining)→ 已用 6000/5000=120% → clamp 100。
    #[test]
    fn parse_used_over_limit_clamps_hundred() {
        let json = r#"{
            "usage": {"limit": "5000", "used": "6000"},
            "limits": [
                {"window": {"duration": 300, "timeUnit": "TIME_UNIT_MINUTE"},
                 "detail": {"limit": "5000", "used": "6000"}}
            ]
        }"#;
        let windows = parse(json).expect("应解析成功").windows.expect("双窗");
        assert_eq!(windows.five_hour.used_percent, 100);
    }

    /// 实测形态:detail 无 used 仅 {limit, remaining, resetTime} → remaining 换算回退
    /// ((100-91)/100=9%——91 与 9 差异显著,防「直接拿 remaining 当结果」回归)。
    #[test]
    fn parse_detail_without_used_falls_back_remaining_convert() {
        let json = r#"{
            "usage": {"limit": "100", "remaining": "91", "resetTime": "2026-02-25T04:01:38Z"},
            "limits": [
                {"window": {"duration": 300, "timeUnit": "TIME_UNIT_MINUTE"},
                 "detail": {"limit": "100", "remaining": "91", "resetTime": "2026-02-25T04:01:38Z"}}
            ]
        }"#;
        let windows = parse(json).expect("应解析成功").windows.expect("双窗");
        assert_eq!(windows.five_hour.used_percent, 9);
        assert_eq!(windows.seven_day.used_percent, 9);
    }

    /// 非有限数值不得经浮点饱和伪装为 0%/100%；任一窗口非法即整体失败。
    #[test]
    fn parse_non_finite_numeric_fields_fail_instead_of_fabricating_percentages() {
        for invalid in ["NaN", "inf", "-inf", "infinity", ""] {
            let five_hour_limit = format!(
                r#"{{"usage":{{"limit":"100","used":"1"}},"limits":[{{"window":{{"duration":300,"timeUnit":"TIME_UNIT_MINUTE"}},"detail":{{"limit":"{invalid}","used":"5","remaining":"50"}}}}]}}"#
            );
            assert!(
                parse(&five_hour_limit).is_err(),
                "5h limit={invalid} 必须失败"
            );
            let seven_day_limit = format!(
                r#"{{"usage":{{"limit":"{invalid}","used":"1"}},"limits":[{{"window":{{"duration":300,"timeUnit":"TIME_UNIT_MINUTE"}},"detail":{{"limit":"100","used":"5"}}}}]}}"#
            );
            assert!(
                parse(&seven_day_limit).is_err(),
                "7d limit={invalid} 必须失败"
            );
            let missing_used_remaining = format!(
                r#"{{"usage":{{"limit":"100","remaining":"{invalid}"}},"limits":[{{"window":{{"duration":300,"timeUnit":"TIME_UNIT_MINUTE"}},"detail":{{"limit":"100","used":"5"}}}}]}}"#
            );
            assert!(
                parse(&missing_used_remaining).is_err(),
                "remaining={invalid} 且缺 used 必须失败"
            );
            let used_nan = format!(
                r#"{{"usage":{{"limit":"100","used":"{invalid}","remaining":"50"}},"limits":[{{"window":{{"duration":300,"timeUnit":"TIME_UNIT_MINUTE"}},"detail":{{"limit":"100","used":"{invalid}","remaining":"50"}}}}]}}"#
            );
            let parsed = parse(&used_nan).expect("used 非法等同缺失，remaining 换算仍有效");
            assert_eq!(
                parsed.windows.unwrap().five_hour.used_percent,
                50,
                "used={invalid} 必须回退 remaining 换算而非伪造 0%"
            );
        }
    }
}
