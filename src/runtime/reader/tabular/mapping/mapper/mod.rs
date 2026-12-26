//! 表格行到 `RawRecord` 的映射编排。
//!
//! 该模块是 `tabular` 读取流程的"第二阶段"，负责把统一表格结构映射为
//! [`RawRecord`](crate::model::data::raw_record::RawRecord)。
//!
//! 子模块分工：
//! - [`record_mapper`]：单行字段映射、扩展字段与兜底推断；
//! - [`field_resolver`]：日期/数值/文本字段解析工具；
//! - [`normalize`]：单元格文本规范化。

use std::collections::HashMap;

use log::{debug, info, warn};
use regex::Regex;

use crate::{
    error::{ImporterError, ImporterResult},
    model::{data::raw_record::RawRecord, mapping::field_mapping::FieldMapping},
};

mod field_resolver;
mod normalize;
mod record_mapper;

pub(crate) use normalize::normalize_cell_value;
use record_mapper::DATE_FALLBACK_KEYS;

use crate::runtime::reader::tabular::{TabularRecordReader, table::TabularData};

// Column offsets and extraction expressions are fixed for the entire statement.
struct Fields<'a> {
    split: Option<(&'static str, &'static str)>,
    columns: &'a HashMap<&'a str, usize>,
    patterns: &'a HashMap<&'a str, Regex>,
    cells: &'a [String],
}
impl Fields<'_> {
    fn get(&self, name: &str) -> Option<&String> {
        self.cells.get(*self.columns.get(name)?)
    }
}

impl TabularRecordReader {
    /// 将表格数据映射为标准 `RawRecord` 列表。
    ///
    /// # 参数
    /// - `table`：格式读取阶段产出的统一表格结构。
    /// - `mapping`：字段映射配置，可选。
    ///
    /// # 返回值
    /// 返回映射后的记录集合。
    ///
    /// # 错误
    /// 严格模式下遇到字段数量不一致或映射异常时返回错误。
    pub(in crate::runtime::reader::tabular) fn map_table_to_records(
        &self,
        table: TabularData,
        mapping: Option<&FieldMapping>,
    ) -> ImporterResult<Vec<RawRecord>> {
        let mut columns = HashMap::with_capacity(table.headers.len());
        let mut duplicates = std::collections::HashSet::new();
        for (i, name) in table.headers.iter().enumerate() {
            if !name.is_empty() && columns.insert(name.as_str(), i).is_some() {
                duplicates.insert(name.as_str());
            }
        }
        for name in duplicates {
            let referenced = mapping.is_none_or(|m| {
                Self::mapped_specs(m)
                    .into_iter()
                    .any(|(_, spec)| spec.is_some_and(|field| field.column_name() == name))
                    || m.extra_fields.iter().any(|(key, source)| {
                        source == name || (key == name && !columns.contains_key(source.as_str()))
                    })
            });
            if referenced {
                return Err(ImporterError::Config(format!(
                    "duplicate column '{name}' is referenced by the mapping, use unique headers"
                )));
            }
            // Never let a duplicate value leak back through implicit fallbacks.
            columns.remove(name);
            warn!("stage=map ignoring duplicate unmapped column '{name}'");
        }
        let split = Self::find_split_columns(&columns);
        let mut patterns = HashMap::new();
        if let Some(mapping) = mapping {
            if mapping.income_amount.is_some() != mapping.expense_amount.is_some()
                || (mapping.income_amount.is_some() && mapping.amount.is_some())
            {
                return Err(ImporterError::Config(
                    "use amount or both income_amount and expense_amount".into(),
                ));
            }
            for (key, spec) in Self::mapped_specs(mapping) {
                let Some(spec) = spec else { continue };
                let col = spec.column_name();
                if !columns.contains_key(col) && spec.default_value().is_none() {
                    let msg = format!(
                        "mapping field={key} missing column '{col}', check header and skip_header_lines"
                    );
                    if self.strict_mode || matches!(key, "income_amount" | "expense_amount") {
                        return Err(ImporterError::Config(msg));
                    }
                    warn!("{msg}");
                }
                if !matches!(spec.transformer(), None | Some("abs" | "negate")) {
                    return Err(ImporterError::Config(format!(
                        "field={key} invalid transform, expected abs or negate"
                    )));
                }
                if let Some(pattern) = spec.regex_extract_pattern() {
                    let re = Regex::new(pattern).map_err(|e| {
                        ImporterError::Config(format!(
                            "field={key} column={col} invalid regex_extract: {e}"
                        ))
                    })?;
                    patterns.insert(pattern, re);
                }
            }
        }
        let expected_columns = if self.has_header {
            table.headers.len()
        } else {
            table
                .rows
                .iter()
                .find(|r| !Self::is_blank_row(&r.cells))
                .map_or(0, |r| r.cells.len())
        };
        if !self.has_header && expected_columns > table.headers.len() {
            return Err(ImporterError::Config(
                "too many positional columns (max 256)".into(),
            ));
        }
        if !self.has_header
            && let Some(mapping) = mapping
        {
            for (_, spec) in Self::mapped_specs(mapping) {
                if let Some(spec) = spec
                    && columns
                        .get(spec.column_name())
                        .is_some_and(|&index| index >= expected_columns)
                    && spec.default_value().is_none()
                {
                    return Err(ImporterError::Config(format!(
                        "positional column {} exceeds row width {expected_columns}",
                        spec.column_name()
                    )));
                }
            }
        }
        let mut records = Vec::with_capacity(table.rows.len());
        let mut mapping_errors = 0usize;

        for mut row in table.rows {
            if Self::is_blank_row(&row.cells) || Self::is_summary_row(&row.cells) {
                continue;
            }

            if self.is_non_transaction_footer_row(&row.cells, &columns, mapping) {
                debug!(
                    "Line {}: skipping non-transaction footer row without date or amount",
                    row.line_no
                );
                continue;
            }

            // 某些银行 CSV 数据行会在末尾追加一个分隔符，导致"多 1 个空列"。
            // 这里裁掉超出的尾部空列，避免把格式噪音当成结构错误。
            while row.cells.len() > expected_columns
                && row
                    .cells
                    .last()
                    .map(|value| value.trim().is_empty())
                    .unwrap_or(false)
            {
                row.cells.pop();
            }

            if row.cells.len() != expected_columns {
                warn!(
                    "Line {}: field count mismatch (expected {}, got {})",
                    row.line_no,
                    expected_columns,
                    row.cells.len()
                );

                if self.strict_mode {
                    return Err(ImporterError::Parse {
                        line: row.line_no,
                        message: format!(
                            "Field count mismatch (expected {}, got {})",
                            expected_columns,
                            row.cells.len()
                        ),
                    });
                }
                mapping_errors += 1;
                continue;
            }

            for value in &mut row.cells {
                if value.starts_with('=') {
                    *value = normalize_cell_value(value);
                }
            }
            let fields = Fields {
                split,
                columns: &columns,
                patterns: &patterns,
                cells: &row.cells,
            };
            match self.map_to_raw_record(&fields, mapping) {
                Ok(mut record) => {
                    record.source_line = row.line_no;
                    records.push(record);
                }
                Err(error) => {
                    mapping_errors += 1;
                    warn!("Line {}: mapping error - {}", row.line_no, error);

                    if self.strict_mode {
                        return Err(ImporterError::Parse {
                            line: row.line_no,
                            message: format!("Mapping error: {error}"),
                        });
                    }
                }
            }
        }

        let total_errors = table.pre_parse_errors + mapping_errors;
        info!(
            "{} parsing complete: {} records parsed, {} errors",
            table.source_name,
            records.len(),
            total_errors
        );

        if records.is_empty() {
            return Err(ImporterError::Config(format!(
                "stage=map no usable rows, failed={total_errors}, check header and skip_header_lines"
            )));
        }
        Ok(records)
    }

    /// 是否为空白行。
    fn is_blank_row(cells: &[String]) -> bool {
        cells.iter().all(|value| value.trim().is_empty())
    }

    /// 是否为汇总/合计尾行。
    fn is_summary_row(cells: &[String]) -> bool {
        let Some(first_non_empty) = cells.iter().find_map(|value| {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            }
        }) else {
            return false;
        };

        first_non_empty.contains("合计")
            || first_non_empty.eq_ignore_ascii_case("total")
            || first_non_empty.eq_ignore_ascii_case("subtotal")
    }

    /// Identify explanatory footer rows before strict field-count/date checks.
    ///
    /// Bank spreadsheets may retain only the first non-empty cell for a footer
    /// such as "以上数据仅供参考|具体内容请以柜台为准".  Such a row has no
    /// transaction date and no source amount, so it is safe to ignore in either
    /// strictness mode.  A row with any source amount remains in the normal
    /// mapping path and therefore keeps the existing missing-date behavior.
    fn is_non_transaction_footer_row(
        &self,
        cells: &[String],
        columns: &HashMap<&str, usize>,
        mapping: Option<&FieldMapping>,
    ) -> bool {
        let Some(mapping) = mapping else {
            return false;
        };

        let has_source_value = |column: &str| {
            columns
                .get(column)
                .and_then(|index| cells.get(*index))
                .is_some_and(|value| !value.trim().is_empty())
        };
        if cells
            .iter()
            .filter(|value| !value.trim().is_empty())
            .count()
            != 1
        {
            return false;
        }

        let has_amount = [
            mapping.amount.as_ref(),
            mapping.income_amount.as_ref(),
            mapping.expense_amount.as_ref(),
        ]
        .into_iter()
        .flatten()
        .any(|spec| has_source_value(spec.column_name()));
        let has_split_amount = Self::find_split_columns(columns)
            .is_some_and(|(income, expense)| has_source_value(income) || has_source_value(expense));
        if has_amount || has_split_amount {
            return false;
        }

        let has_valid_date = mapping
            .date
            .as_ref()
            .and_then(|spec| {
                let source_value = columns
                    .get(spec.column_name())
                    .and_then(|index| cells.get(*index))
                    .and_then(|value| self.non_empty_value(Some(value.as_str())));
                source_value.or_else(|| {
                    spec.default_value()
                        .and_then(|value| self.non_empty_value(Some(value)))
                })
            })
            .and_then(|value| self.parse_date(value, &mapping.date_formats))
            .is_some();
        if has_valid_date {
            return false;
        }

        // Preserve the common date-column fallback used by the mapper when the
        // mapping does not explicitly declare a date field.
        !DATE_FALLBACK_KEYS.into_iter().any(|key| {
            columns
                .get(key)
                .and_then(|index| cells.get(*index))
                .and_then(|value| self.non_empty_value(Some(value)))
                .and_then(|value| self.parse_date(value, &mapping.date_formats))
                .is_some()
        })
    }
}
