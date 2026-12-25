//! 字段解析工具。
//!
//! 本模块提供从字段映射中解析日期、数值、文本的通用方法，
//! 供 record_mapper 和 fallback 逻辑复用。

use super::Fields;

use chrono::{NaiveDate, NaiveDateTime};

use rust_decimal::Decimal;

use crate::{
    error::{ImporterError, ImporterResult},
    model::mapping::field_spec::FieldSpec,
    utils::{decimal::parse_decimal_with_transform, time::parse_excel_serial_date},
};

use crate::runtime::reader::tabular::TabularRecordReader;

impl TabularRecordReader {
    /// 从候选键中取第一个非空文本值。
    pub(super) fn first_non_empty_text(
        &self,
        fields: &Fields<'_>,
        keys: &[&str],
    ) -> Option<String> {
        keys.iter().find_map(|key| {
            self.non_empty_value(fields.get(key).map(String::as_str))
                .map(str::to_string)
        })
    }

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

        let Some(value) = self.resolve_text_field(fields, spec)? else {
            return Ok(None);
        };
        let date = self.parse_date(&value, formats);
        if self.strict_mode && date.is_none() {
            return Err(ImporterError::Conversion(format!(
                "invalid date in column '{}'",
                spec.column_name()
            )));
        }
        Ok(date)
    }

    /// 映射数值字段，并应用可选 transform。
    pub(super) fn map_decimal(
        &self,
        fields: &Fields<'_>,
        spec: Option<&FieldSpec>,
    ) -> ImporterResult<Option<Decimal>> {
        let Some(spec) = spec else {
            return Ok(None);
        };

        self.resolve_text_field(fields, spec)?
            .map(|value| {
                parse_decimal_with_transform(&value, spec.transformer()).ok_or_else(|| {
                    ImporterError::Conversion(format!(
                        "invalid decimal in column '{}'",
                        spec.column_name()
                    ))
                })
            })
            .transpose()
    }

    /// 映射文本字段。
    pub(super) fn map_text(
        &self,
        fields: &Fields<'_>,
        spec: Option<&FieldSpec>,
    ) -> ImporterResult<Option<String>> {
        let Some(spec) = spec else {
            return Ok(None);
        };

        self.resolve_text_field(fields, spec)
    }

    /// 解析一个文本字段，支持默认值和 regex_extract。
    pub(super) fn resolve_text_field(
        &self,
        fields: &Fields<'_>,
        spec: &FieldSpec,
    ) -> ImporterResult<Option<String>> {
        let base_value = fields
            .get(spec.column_name())
            .and_then(|value| self.non_empty_value(Some(value.as_str())))
            .or_else(|| {
                spec.default_value()
                    .and_then(|value| self.non_empty_value(Some(value)))
            });

        let Some(base_value) = base_value else {
            return Ok(None);
        };

        let Some(pattern) = spec.regex_extract_pattern() else {
            return Ok(Some(base_value.to_owned()));
        };
        let regex = &fields.patterns[pattern];
        let value = base_value;
        let captures = match regex.captures(value) {
            Some(captures) => captures,
            None => return Ok(None),
        };

        let matched = captures
            .get(1)
            .or_else(|| captures.get(0))
            .map(|value| value.as_str())
            .and_then(|value| self.non_empty_value(Some(value)))
            .map(str::to_string);

        Ok(matched)
    }

    /// 把空字符串或全空白字符串转换为 `None`。
    pub(super) fn non_empty_value<'a>(&self, value: Option<&'a str>) -> Option<&'a str> {
        value.and_then(|value| {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            }
        })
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
            "%Y-%m-%d",
            "%Y/%m/%d",
            "%Y.%m.%d",
            "%Y-%m-%d %H:%M:%S",
            "%Y/%m/%d %H:%M:%S",
            "%Y-%m-%d %H:%M",
        ];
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
