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
    model::mapping::field_mapping::FieldMapping,
};

mod field_resolver;
mod normalize;
mod record_mapper;

pub(crate) use normalize::normalize_cell_value;
use record_mapper::DATE_FALLBACK_KEYS;

use crate::runtime::reader::tabular::{Emit, RowData, TabularRecordReader, legacy::Layout};

// Column offsets and extraction expressions are fixed for the entire statement.
struct Fields<'a> {
    layout: Option<Layout>,
    split: Option<(&'static str, &'static str)>,
    columns: &'a HashMap<&'a str, usize>,
    patterns: &'a HashMap<String, Regex>,
    cells: &'a [String],
    payees: &'a [usize],
    references: &'a [usize],
    currencies: &'a [usize],
    extra: &'a [(&'a str, usize, String)],
}
impl Fields<'_> {
    fn with_cells<'a>(&'a self, cells: &'a [String]) -> Fields<'a> {
        Fields { cells, ..*self }
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.cell(*self.columns.get(name)?)
    }

    fn cell(&self, index: usize) -> Option<&str> {
        let v = self.cells.get(index)?.trim();
        (!v.is_empty()).then_some(v)
    }
}

impl TabularRecordReader {
    // Batch preflight calls this before any destination can be committed.
    pub(crate) fn mapping_patterns(
        mapping: &FieldMapping,
    ) -> ImporterResult<HashMap<String, Regex>> {
        let mut patterns = HashMap::new();
        if mapping.income_amount.is_some() != mapping.expense_amount.is_some()
            || (mapping.income_amount.is_some() && mapping.amount.is_some())
        {
            return Err(ImporterError::Config(
                "use amount or both income_amount and expense_amount".into(),
            ));
        }
        for (key, spec) in mapping.specs() {
            let col = spec.column_name();
            if col.trim().is_empty() {
                return Err(ImporterError::Config(format!(
                    "field={key} requires a nonempty column name"
                )));
            }
            if !matches!(spec.transformer(), None | Some("abs" | "negate")) {
                return Err(ImporterError::Config(format!(
                    "field={key} invalid transform, expected abs or negate"
                )));
            }
            if let Some(pattern) = spec.regex_extract_pattern()
                && !patterns.contains_key(pattern)
            {
                let re = Regex::new(pattern).map_err(|e| {
                    ImporterError::Config(format!(
                        "field={key} column={col} invalid regex_extract: {e}"
                    ))
                })?;
                patterns.insert(pattern.to_owned(), re);
            }
        }
        Ok(patterns)
    }

    /// 每个文件只绑定一次列名，行和单元格在回调返回后释放。
    pub(in crate::runtime::reader::tabular) fn map_rows(
        &self,
        source: &str,
        headers: &[String],
        mapping: Option<&FieldMapping>,
        mut read: impl FnMut(&mut RowData) -> ImporterResult<bool>,
        emit: &mut Emit<'_>,
    ) -> ImporterResult<()> {
        let layout = Layout::detect(self.preset.as_deref(), headers);
        let alternative = layout.map(Layout::mapping).transpose()?;
        let mapping = alternative.as_ref().or(mapping);
        let mut next = |row: &mut RowData| -> ImporterResult<bool> {
            while read(row)? {
                if row.cells.iter().any(|s| !s.is_empty()) {
                    return Ok(true);
                }
            }
            Ok(false)
        };
        let mut row = RowData::default();
        let mut pending = !self.has_header && next(&mut row)?;
        let width = if pending {
            row.cells.len()
        } else {
            headers.len()
        };
        let columns = self.bind_columns(headers, mapping, width)?;
        let compiled;
        let patterns = if alternative.is_none()
            && let Some(patterns) = &self.patterns
        {
            patterns
        } else {
            compiled = mapping
                .map(Self::mapping_patterns)
                .transpose()?
                .unwrap_or_default();
            &compiled
        };
        // Decide legacy reverse mappings by header presence once. A blank cell
        // must never reverse the direction for just one row.
        let mut extra = Vec::new();
        for (key, column) in mapping.into_iter().flat_map(|m| &m.extra_fields) {
            let binding = columns
                .get(column.as_str())
                .map(|i| (key, i))
                .or_else(|| columns.get(key.as_str()).map(|i| (column, i)));
            if let Some((key, &i)) = binding {
                extra.push((
                    key.as_str(),
                    i,
                    crate::utils::metadata::normalize_metadata_key("", key),
                ));
            }
        }
        extra.sort_unstable();
        // Bind only existing fallback columns, preserving priority even if
        // the first candidate is blank or a sheet row omits trailing cells.
        let offsets = |names: &[&str]| {
            names
                .iter()
                .filter_map(|name| columns.get(name).copied())
                .collect::<Vec<_>>()
        };
        let fields = Fields {
            payees: &offsets(&["交易对方", "对方户名", "对手户名", "payee", "counterparty"]),
            references: &offsets(&["交易流水号", "流水号", "reference", "orderId", "交易单号"]),
            currencies: &offsets(&["币种", "currency", "Currency"]),
            extra: &extra,
            split: Self::find_split_columns(&columns),
            columns: &columns,
            patterns,
            layout,
            cells: &[],
        };
        // Named spreadsheet cells carry absolute column offsets. Missing
        // trailing cells and unnamed columns do not change the mapping.
        let named_sheet = source == "XLSX" && self.has_header;
        let (mut count, mut failed) = (0, 0);
        while std::mem::take(&mut pending) || next(&mut row)? {
            if self.is_footer(&fields.with_cells(&row.cells), mapping) {
                debug!("stage=map line={} skipped=footer", row.line_no);
                continue;
            }

            // 某些银行 CSV 数据行会在末尾追加一个分隔符，导致"多 1 个空列"。
            // 这里裁掉超出的尾部空列，避免把格式噪音当成结构错误。
            while row.cells.len() > width && row.cells.last().is_some_and(String::is_empty) {
                row.cells.pop();
            }

            // Missing funding channel is valid only at the end of a balance export.
            let len = row.cells.len();
            let result = if named_sheet
                || len == width
                || (layout == Some(Layout::AlipayFlow) && len + 1 == width)
            {
                for cell in &mut row.cells {
                    if cell.starts_with('=') {
                        *cell = normalize_cell_value(cell);
                    }
                }
                self.map_to_raw_record(&fields.with_cells(&row.cells), mapping)
            } else {
                Err(ImporterError::Conversion(format!(
                    "Field count mismatch (expected {width}, got {len})"
                )))
            };
            match result {
                Ok(mut record) => {
                    record.source_line = row.line_no;
                    emit(record)?;
                    count += 1;
                }
                Err(error) => {
                    failed += 1;
                    let error = error.at_row("map", row.line_no);
                    if self.strict_mode {
                        return Err(error);
                    }
                    warn!(
                        "provider={} {error}",
                        self.provider.as_deref().unwrap_or("unknown")
                    );
                }
            }
        }

        info!("stage=map format={source} rows={count} failed={failed}");
        if count == 0 {
            return Err(ImporterError::Config(format!(
                "no usable rows, failed={failed}, check header and skip_header_lines"
            ))
            .with_context("stage=map"));
        }
        Ok(())
    }

    // Bind named and positional columns once, before any callback can run.
    fn bind_columns<'a>(
        &self,
        headers: &'a [String],
        mapping: Option<&FieldMapping>,
        width: usize,
    ) -> ImporterResult<HashMap<&'a str, usize>> {
        if width > headers.len() {
            return Err(ImporterError::Config(
                "too many positional columns (max 256)".into(),
            ));
        }
        let mut columns = HashMap::with_capacity(headers.len());
        let mut duplicates = std::collections::HashSet::new();
        for (i, name) in headers.iter().enumerate() {
            if !name.is_empty() && columns.insert(name.as_str(), i).is_some() {
                duplicates.insert(name.as_str());
            }
        }
        for name in duplicates {
            let referenced = mapping.is_none_or(|m| {
                m.specs().any(|(_, spec)| spec.column_name() == name)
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
        for (key, spec) in mapping.into_iter().flat_map(FieldMapping::specs) {
            if spec.default_value().is_some() {
                continue;
            }
            let col = spec.column_name();
            match columns.get(col) {
                Some(&i) if i >= width => {
                    return Err(ImporterError::Config(format!(
                        "positional column {col} exceeds row width {width}"
                    )));
                }
                Some(_) => {}
                None => {
                    let msg = format!(
                        "mapping field={key} missing column '{col}', check header and skip_header_lines"
                    );
                    if self.strict_mode || matches!(key, "income_amount" | "expense_amount") {
                        return Err(ImporterError::Config(msg));
                    }
                    warn!("{msg}");
                }
            }
        }
        Ok(columns)
    }

    // A merchant called Total can be a real transaction. Only a summary
    // marker without a transaction date or an isolated note may be skipped.
    fn is_footer(&self, fields: &Fields<'_>, mapping: Option<&FieldMapping>) -> bool {
        let mut values = fields
            .cells
            .iter()
            .map(|v| v.trim())
            .filter(|v| !v.is_empty());
        let Some(first) = values.next() else {
            return true;
        };
        let marker = first.trim_end_matches([':', '：']);
        let summary = marker.ends_with("合计")
            || marker == "合计金额"
            || marker == "总计"
            || marker.eq_ignore_ascii_case("total")
            || marker.eq_ignore_ascii_case("subtotal");
        if !summary && values.next().is_some() {
            return false;
        }
        let Some(m) = mapping else { return false };
        let value = |key: &str| fields.get(key);
        let date = m
            .date
            .as_ref()
            .and_then(|spec| value(spec.column_name()).or(spec.default_value()));
        if date
            .into_iter()
            .chain(DATE_FALLBACK_KEYS.into_iter().filter_map(value))
            .any(|v| self.parse_date(v, &m.date_formats).is_some())
        {
            return false;
        }
        if summary {
            return true;
        }
        ![
            &m.amount,
            &m.income_amount,
            &m.expense_amount,
            &m.quantity,
            &m.unit_price,
            &m.fee,
            &m.tax,
            &m.split_new_quantity,
            &m.split_total_cost,
        ]
        .into_iter()
        .flatten()
        .any(|spec| value(spec.column_name()).is_some())
            && !fields
                .split
                .is_some_and(|(a, b)| value(a).is_some() || value(b).is_some())
    }
}
