//! 字段解析工具。
//!
//! 本模块提供从字段映射中解析日期、数值、文本的通用方法，
//! 供 record_mapper 和 fallback 逻辑复用。

use super::Fields;

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};

use rust_decimal::Decimal;

use crate::{
    error::{ImporterError, ImporterResult},
    model::mapping::field_spec::FieldSpec,
    utils::{decimal::parse_decimal_with_transform, time::parse_excel_serial_date},
};

use crate::runtime::reader::tabular::TabularRecordReader;

impl Fields<'_> {
    /// 先取源单元格，空值再用默认文本，最后执行提取正则。优先第一捕获组，
    /// 该组未参与匹配时用完整匹配。未命中或结果为空返回缺失，不再重试默认值。
    pub(super) fn resolve<'a>(&'a self, spec: &'a FieldSpec) -> Option<&'a str> {
        let value = self.get(spec.column_name()).or_else(|| {
            spec.default_value()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })?;
        let Some(pattern) = spec.regex_extract_pattern() else {
            return Some(value);
        };
        let regex = &self.patterns[pattern];
        let found = if regex.captures_len() == 1 {
            regex.find(value)?
        } else {
            let captures = regex.captures(value)?;
            captures.get(1).or_else(|| captures.get(0))?
        };
        let matched = found.as_str().trim();
        (!matched.is_empty()).then_some(matched)
    }

    /// 仅在填入源记录时复制文本，提取过程一直借用单元格或配置。
    pub(super) fn text(&self, spec: &Option<FieldSpec>) -> Option<String> {
        self.resolve(spec.as_ref()?).map(str::to_owned)
    }

    /// 依照预绑定顺序选第一个非空值，适用于同一含义有多种常用列名的情况。
    pub(super) fn first(&self, indices: &[usize]) -> Option<String> {
        indices
            .iter()
            .find_map(|&i| self.cell(i))
            .map(str::to_owned)
    }

    /// 没配置或没提取到值时返回空。有文本却不能精确解析时返回带列名的错误，避免误当零。
    pub(super) fn decimal(&self, spec: &Option<FieldSpec>) -> ImporterResult<Option<Decimal>> {
        let Some(spec) = spec else { return Ok(None) };
        self.resolve(spec)
            .map(|value| {
                parse_decimal_with_transform(value, spec.transformer()).ok_or_else(|| {
                    ImporterError::Conversion(format!(
                        "invalid decimal in column '{}'",
                        spec.column_name()
                    ))
                })
            })
            .transpose()
    }
}

/// 快速解析固定宽度的年月日和可选时分秒。数字组合仍交给 chrono 检查日历合法性，
/// 自定义顺序、小数秒或闰秒等情况继续尝试通用格式。
fn standard_date(value: &str) -> Option<(NaiveDate, Option<NaiveTime>)> {
    let b = value.as_bytes();
    if !matches!(b.len(), 10 | 19) || !matches!(b[4], b'-' | b'/') || b[7] != b[4] {
        return None;
    }
    let pair = |i: usize| {
        let (a, b) = (b[i].wrapping_sub(b'0'), b[i + 1].wrapping_sub(b'0'));
        (a < 10 && b < 10).then(|| u32::from(a) * 10 + u32::from(b))
    };
    let year = pair(0)? * 100 + pair(2)?;
    let date = NaiveDate::from_ymd_opt(year as i32, pair(5)?, pair(8)?)?;
    match &b[10..] {
        [] => Some((date, None)),
        [b' ', _, _, b':', _, _, b':', _, _] => {
            let time = NaiveTime::from_hms_opt(pair(11)?, pair(14)?, pair(17)?)?;
            Some((date, Some(time)))
        }
        _ => None,
    }
}

impl TabularRecordReader {
    /// 解析显式日期列并保留成交时间。严格模式拒绝有值却读不出的日期，普通模式可继续找备用列。
    pub(super) fn map_date(
        &self,
        fields: &Fields<'_>,
        spec: Option<&FieldSpec>,
        formats: &[String],
    ) -> ImporterResult<Option<(NaiveDate, Option<chrono::NaiveTime>)>> {
        let Some(spec) = spec else {
            return Ok(None);
        };

        let Some(value) = fields.resolve(spec) else {
            return Ok(None);
        };
        let date = self.parse_date(value, formats);
        if self.strict_mode && date.is_none() {
            return Err(ImporterError::Conversion(format!(
                "invalid date in column '{}'",
                spec.column_name()
            )));
        }
        Ok(date)
    }

    /// 解析日期文本。
    ///
    /// 解析顺序：
    /// 1. 用户配置格式；
    /// 2. 内置常见格式；
    /// 3. Excel 序列日期。
    pub(super) fn parse_date(
        &self,
        value: &str,
        formats: &[String],
    ) -> Option<(NaiveDate, Option<chrono::NaiveTime>)> {
        let common = [
            "%Y%m%d",
            "%Y%m%d%H%M%S",
            "%Y-%m-%d",
            "%Y/%m/%d",
            "%Y.%m.%d",
            "%Y-%m-%d %H:%M:%S",
            "%Y/%m/%d %H:%M:%S",
            "%Y-%m-%d %H:%M",
        ];
        // 只有格式顺序不影响年月日含义时才走快捷路径，避免抢先解释用户指定的日月顺序。
        if formats
            .iter()
            .all(|fmt| common.contains(&fmt.as_str()) || fmt == "%Y/%m/%d %H:%M")
            && let Some(result) = standard_date(value)
        {
            return Some(result);
        }
        for format in formats.iter().map(String::as_str).chain(common) {
            if format.contains(['H', 'I', 'T', 'R', 'r', 'X', '+', 's'])
                && let Ok(dt) = NaiveDateTime::parse_from_str(value, format)
            {
                return Some((dt.date(), Some(dt.time())));
            }
            if let Ok(date) = NaiveDate::parse_from_str(value, format) {
                return Some((date, None));
            }
        }
        parse_excel_serial_date(value)
            .map(|d| (d, crate::utils::time::parse_excel_serial_time(value)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::mapping::field_mapping::FieldMapping;

    /// 对照通用日期解析器，同时保证显式日月顺序优先。
    #[test]
    fn standard_dates_match_chrono_and_custom_order_takes_precedence() {
        let reader = TabularRecordReader::new(Default::default(), 0, true, true);
        let default: FieldMapping = serde_yaml::from_str("{}").unwrap();
        for input in [
            "2024-02-29",
            "2026/03/09",
            "0001-01-01",
            "2026/12/31 23:59:59",
            "2026-12-31 23:59:60",
            "2026-02-29",
            "2026-01-01 24:00:00",
            "2026/03-21",
            "abcd-01-01",
            "2026-01-01 10:2x:20",
            "2026-01-01 10:20:30",
        ] {
            // 特意加入不命中的自定义格式，强制走通用解析路径，核对它和快捷路径的结果。
            let mut formats = default.date_formats.clone();
            formats.insert(0, "custom-%Y-%m-%d".into());
            assert_eq!(
                reader.parse_date(input, &default.date_formats),
                reader.parse_date(input, &formats),
                "{input}"
            );
        }
        assert_eq!(
            reader
                .parse_date("2026-02-03", &["%Y-%d-%m".into()])
                .unwrap()
                .0,
            NaiveDate::from_ymd_opt(2026, 3, 2).unwrap()
        );
    }
}
