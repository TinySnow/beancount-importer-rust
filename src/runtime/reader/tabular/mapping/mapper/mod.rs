//! 表格行到 `RawRecord` 的映射编排。
//!
//! 该模块是 `tabular` 读取流程的"第二阶段"，负责把统一表格结构映射为
//! [`crate::model::data::raw_record::RawRecord`]。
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

/// 整份账单共用列位置、提取正则与候选列。切换记录时只换当前单元格切片。
struct Fields<'a> {
    layout: Option<Layout>,
    split: Option<(&'static str, &'static str)>,
    columns: &'a HashMap<&'a str, usize>,
    patterns: &'a HashMap<String, Regex>,
    cells: &'a [String],
    payees: &'a [usize],
    references: &'a [usize],
    currencies: &'a [usize],
    /// 每项保存扩展原键、来源列下标和规范名称。前者供规则匹配，后者用于识别旧版别名。
    extra: &'a [(&'a str, usize, String)],
}
impl Fields<'_> {
    /// 借用当前行的单元格，复用已绑定的列信息，不复制字符串和正则表。
    fn with_cells<'a>(&'a self, cells: &'a [String]) -> Fields<'a> {
        Fields { cells, ..*self }
    }

    /// 按表头精确找列。缺列和单元格为空都允许字段继续尝试默认值。
    fn get(&self, name: &str) -> Option<&str> {
        self.cell(*self.columns.get(name)?)
    }

    /// 只返回非空文本。短行末尾缺格也按空处理，字符串“0”仍是有效值。
    fn cell(&self, index: usize) -> Option<&str> {
        let v = self.cells.get(index)?.trim();
        (!v.is_empty()).then_some(v)
    }
}

impl TabularRecordReader {
    /// 在打开账单前检查互斥的金额模式、列名和数值变换，按表达式原文去重编译正则。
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

    /// 绑定本文件的表头，再循环读取非空行。读取函数返回假表示到达末尾。
    ///
    /// 普通模式可跳过映射失败的行。读取或下游回调失败要直接向上传递，
    /// 因为它们可能意味着输入不完整、库存已经变化或暂存失败。没有任何可用行也会报错。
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
        // 没有表头就要先读一行确定宽度。pending 提醒下方循环先处理它，不能再跳过第一笔。
        let mut pending = !self.has_header && next(&mut row)?;
        let width = if pending {
            row.cells.len()
        } else {
            headers.len()
        };
        let columns = self.bind_columns(headers, mapping, width)?;
        let compiled;
        // 识别出旧版布局时已经替换了映射，原先预编译的正则表不再适用。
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
        // 优先把右边当列名，只有表头里缺这个名字时才兼容反向写法。
        // 方向只绑定一次，某行恰好为空不能把它的键和值调换。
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
        // 只保留表内存在的候选列，顺序按下面的清单。行内首选值为空时仍能试下一列。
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
        // 具名工作表按坐标取值。行尾未存储的空单元格和无名列不影响已绑定的位置。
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

            // CSV 和位置列通常必须等宽，旧版支付宝资金流水单独允许少最后一列。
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
                    // 此处的错误可能来自转换、库存或写出，不能落入下方只处理映射错误的分支。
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

    /// 为具名列和位置列建立索引，第一条记录发出前就检查列缺失及重名歧义。
    /// 分列缺一侧可能把整类收支漏掉，所以没有默认值时即使普通模式也拒绝。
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
            // 没有显式引用也要从候选表删除，避免自动回退时悄悄取到重名列中的最后一个值。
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

    /// 只跳过没有可识别交易日期的汇总行或孤立说明。商户名叫 Total 也可能是真实交易。
    /// 普通说明只能有一个非空格，且不能占用金额、数量、价格、税费或分拆列。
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
