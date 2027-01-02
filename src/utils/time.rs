//! 时间文本规范化与 Excel 序列时间工具。
//!
//! 该模块用于处理来源不一致的时间文本：
//! - 纯时间（`14:37` / `14:37:15`）
//! - 日期时间文本（`2026-03-06 14:37:15`）
//! - Excel 序列值（如 `46110.5`）
//!
//! 时间统一到秒。纯文本日期和时间按格式取值，Excel 则以天为单位，
//! 要先把整段时间换算到秒再拆开日期与时间，否则午夜进位可能落在错误的交易日。
//!
//! # 示例
//! ```rust
//! use beancount_importer_rust::utils::time::{format_excel_datetime_serial, normalize_time_text};
//!
//! assert_eq!(normalize_time_text("14:37"), Some("14:37:00".to_string()));
//! assert_eq!(normalize_time_text("46110.5"), Some("12:00:00".to_string()));
//! assert_eq!(format_excel_datetime_serial(46087.0), "2026-03-06");
//! ```

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime};

/// 规范化时间文本为 `HH:MM:SS`。
///
/// 支持：
/// - Excel 序列时间（如 `46110.5`）；
/// - 日期时间字符串（如 `2026-03-06 14:37:15`）；
/// - 时间字符串（如 `14:37` / `14:37:15`）。
///
/// # 参数
/// - `raw`：原始时间文本。
///
/// # 返回值
/// 成功返回统一后的 `HH:MM:SS`，否则返回 `None`。
///
/// # 示例
/// ```rust
/// use beancount_importer_rust::utils::time::normalize_time_text;
///
/// assert_eq!(normalize_time_text("2026-03-06 14:37"), Some("14:37:00".to_string()));
/// assert_eq!(normalize_time_text("14:37:15"), Some("14:37:15".to_string()));
/// assert_eq!(normalize_time_text(""), None);
/// ```
pub fn normalize_time_text(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some(time) = parse_excel_serial_time(trimmed) {
        return Some(time.format("%H:%M:%S").to_string());
    }

    const DATETIME_FORMATS: [&str; 7] = [
        "%Y-%m-%d %H:%M:%S",
        "%Y/%m/%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y/%m/%d %H:%M",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y%m%d%H%M%S",
    ];
    for format in DATETIME_FORMATS {
        if let Ok(value) = NaiveDateTime::parse_from_str(trimmed, format) {
            return Some(value.time().format("%H:%M:%S").to_string());
        }
    }

    const TIME_FORMATS: [&str; 3] = ["%H:%M:%S", "%H:%M", "%H:%M:%S%.f"];
    for format in TIME_FORMATS {
        if let Ok(value) = NaiveTime::parse_from_str(trimmed, format) {
            return Some(value.format("%H:%M:%S").to_string());
        }
    }

    None
}

/// 解析 Excel 序列值中的时间分量。
///
/// Excel 把一天表示为 `1.0`，小数部分对应一天中的时间比例。
///
/// # 参数
/// - `value`：Excel 序列文本。
///
/// # 返回值
/// 若存在有效小数时间分量，返回对应 [`NaiveTime`]。
///
/// # 示例
/// ```rust
/// use beancount_importer_rust::utils::time::parse_excel_serial_time;
///
/// assert_eq!(
///     parse_excel_serial_time("46110.5").map(|t| t.format("%H:%M:%S").to_string()),
///     Some("12:00:00".to_string())
/// );
/// assert_eq!(parse_excel_serial_time("46110"), None);
/// ```
pub fn parse_excel_serial_time(value: &str) -> Option<NaiveTime> {
    let serial: f64 = value.parse().ok()?;
    // 整数序列只说明日期，不能据此推断原表明确记录了零点成交。
    if serial.fract() == 0.0 {
        return None;
    }
    excel_datetime(serial).map(|dt| dt.time())
}

/// 按 1900 日期系统使用的基准日换算。先限制可接受范围，再把整段时长一次舍入到秒。
/// 例如距午夜不足半秒时，日期和时间必须一起进到下一天。
fn excel_datetime(serial: f64) -> Option<NaiveDateTime> {
    if !(0.0..2_958_466.0).contains(&serial) {
        return None;
    }
    NaiveDate::from_ymd_opt(1899, 12, 30)?
        .and_hms_opt(0, 0, 0)?
        .checked_add_signed(Duration::try_seconds((serial * 86_400.0).round() as i64)?)
}

/// 解析 Excel 数值序列日期（1900 日期系统）。
///
/// 仅接受 1970~2200 年之间的日期，避免把普通数字误判为日期。
///
/// # 示例
/// ```rust
/// use beancount_importer_rust::utils::time::parse_excel_serial_date;
///
/// assert_eq!(
///     parse_excel_serial_date("46000").map(|d| d.to_string()),
///     Some("2025-12-09".to_string())
/// );
/// assert_eq!(parse_excel_serial_date("100"), None);
/// ```
pub fn parse_excel_serial_date(value: &str) -> Option<NaiveDate> {
    let date = excel_datetime(value.parse().ok()?)?.date();
    (1970..=2200).contains(&date.year()).then_some(date)
}

/// 将 Excel 日期时间序列值格式化为稳定文本。
///
/// 输出规则：
/// - 仅有时间分量：`HH:MM:SS`
/// - 日期+时间：`YYYY-MM-DD HH:MM:SS`
/// - 仅日期：`YYYY-MM-DD`
///
/// # 示例
/// ```rust
/// use beancount_importer_rust::utils::time::format_excel_datetime_serial;
///
/// assert_eq!(format_excel_datetime_serial(0.5), "12:00:00");
/// assert_eq!(format_excel_datetime_serial(46087.0), "2026-03-06");
/// assert_eq!(format_excel_datetime_serial(46087.60920138889), "2026-03-06 14:37:15");
/// ```
pub fn format_excel_datetime_serial(serial: f64) -> String {
    let Some(dt) = excel_datetime(serial) else {
        return serial.to_string();
    };
    if serial > 0.0 && serial < 1.0 {
        dt.time().to_string()
    } else if serial.fract() == 0.0 {
        dt.date().to_string()
    } else {
        dt.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::{format_excel_datetime_serial, normalize_time_text, parse_excel_serial_date};

    /// 一天的小数部分换算成时分秒。
    #[test]
    fn normalizes_excel_serial_time_to_hhmmss() {
        assert_eq!(normalize_time_text("46110.5"), Some("12:00:00".to_string()));
    }

    /// 日期时间文本只保留时刻。
    #[test]
    fn normalizes_datetime_text_to_hhmmss() {
        assert_eq!(
            normalize_time_text("2026-03-06 14:37:15"),
            Some("14:37:15".to_string())
        );
        assert_eq!(normalize_time_text("14:37"), Some("14:37:00".to_string()));
    }

    /// 限制年份，防止普通编号被误读成日期。
    #[test]
    fn parses_excel_serial_date_with_reasonable_year_guard() {
        assert_eq!(
            parse_excel_serial_date("46000").map(|date| date.to_string()),
            Some("2025-12-09".to_string())
        );
        assert_eq!(parse_excel_serial_date("100"), None);
    }

    /// 日期、时刻和完整时间分别使用稳定的文本格式。
    #[test]
    fn formats_excel_datetime_serial_stably() {
        assert_eq!(
            format_excel_datetime_serial(46087.60920138889),
            "2026-03-06 14:37:15"
        );
        assert_eq!(format_excel_datetime_serial(0.5), "12:00:00");
        assert_eq!(format_excel_datetime_serial(46087.0), "2026-03-06");
    }
}
