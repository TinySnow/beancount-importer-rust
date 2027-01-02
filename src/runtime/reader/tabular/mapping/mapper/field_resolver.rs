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
    /// Borrow the source, default or matched capture until a record needs ownership.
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

    pub(super) fn text(&self, spec: &Option<FieldSpec>) -> Option<String> {
        self.resolve(spec.as_ref()?).map(str::to_owned)
    }

    pub(super) fn first(&self, indices: &[usize]) -> Option<String> {
        indices
            .iter()
            .find_map(|&i| self.cell(i))
            .map(str::to_owned)
    }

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

// Only the fixed-width forms covered by the built-in formats qualify.
// Leave custom field order, fractional times and leap seconds to chrono.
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
    /// Keep execution time when present.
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
            // The unmatched custom format forces the general parser.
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
