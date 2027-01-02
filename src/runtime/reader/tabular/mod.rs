//! 表格读取入口（CSV/XLS/XLSX）。
//!
//! 该模块把“格式解析 + 字段映射”封装到 [`TabularRecordReader`] 中，
//! 对外提供统一的文件读取接口。
//!
//! 读取流程分为两步：
//! 1. 识别表头，再从 CSV 或首张工作表逐行读取。
//! 2. 根据可选 [`FieldMapping`](crate::model::mapping::field_mapping::FieldMapping)
//!    将行数据映射为 [`RawRecord`](crate::model::data::raw_record::RawRecord)。
//!
//! # 示例
//! ```rust,no_run
//! use std::path::Path;
//!
//! use beancount_importer_rust::{
//!     model::config::tabular_options::TabularOptions,
//!     runtime::reader::tabular::TabularRecordReader,
//! };
//!
//! let reader = TabularRecordReader::new(
//!     TabularOptions::default(),
//!     1,    // 跳过首行说明文字
//!     true, // 源文件包含表头
//!     false,
//! );
//!
//! let _records = reader.read_file(Path::new("statement.xlsx"), None)?;
//! # Ok::<(), beancount_importer_rust::error::ImporterError>(())
//! ```

use std::path::Path;

use crate::{
    error::ImporterResult,
    model::{
        config::tabular_options::TabularOptions, data::raw_record::RawRecord,
        mapping::field_mapping::FieldMapping,
    },
};

mod formats;
mod legacy;
mod mapping;

#[derive(Default)]
struct RowData {
    line_no: usize,
    cells: Vec<String>,
}

type Emit<'a> = dyn FnMut(RawRecord) -> ImporterResult<()> + 'a;

/// 读取 CSV/电子表格并映射为 `RawRecord` 的统一读取器。
#[derive(Clone)]
pub struct TabularRecordReader {
    /// CSV/XLS(X) 通用解析配置（分隔符、编码、注释符等）。
    tabular_options: TabularOptions,
    /// 读取前跳过的原始行数。
    skip_lines: usize,
    /// 输入数据是否包含表头行。
    has_header: bool,
    /// 严格模式：遇到字段数量或映射错误时立即返回错误。
    pub(in crate::runtime) strict_mode: bool,
    pub(in crate::runtime) provider: Option<String>,
    preset: Option<String>,
    patterns: Option<std::collections::HashMap<String, regex::Regex>>,
}

impl TabularRecordReader {
    /// 创建表格读取器。
    ///
    /// # 参数
    /// - `tabular_options`：CSV/XLS(X) 通用解析参数。
    /// - `skip_lines`：读取前要跳过的行数。
    /// - `has_header`：是否包含表头。
    /// - `strict_mode`：是否在解析异常时立即失败。
    ///
    /// # 返回值
    /// 返回新的 [`TabularRecordReader`] 实例。
    ///
    /// # 示例
    /// ```rust
    /// use beancount_importer_rust::{
    ///     model::config::tabular_options::TabularOptions,
    ///     runtime::reader::tabular::TabularRecordReader,
    /// };
    ///
    /// let reader = TabularRecordReader::new(TabularOptions::default(), 0, true, false);
    /// let _ = reader;
    /// ```
    pub fn new(
        tabular_options: TabularOptions,
        skip_lines: usize,
        has_header: bool,
        strict_mode: bool,
    ) -> Self {
        Self {
            tabular_options,
            skip_lines,
            has_header,
            strict_mode,
            provider: None,
            preset: None,
            patterns: None,
        }
    }

    pub(crate) fn prepare(
        config: &crate::model::config::provider::ProviderConfig,
        strict: bool,
        mapping: &FieldMapping,
        preset: Option<String>,
    ) -> ImporterResult<Self> {
        let mut reader = Self::new(
            config.tabular_options.clone(),
            config.skip_header_lines,
            config.has_header_row,
            strict,
        );
        reader.tabular_options.validate()?;
        reader.preset = preset;
        reader.patterns = Some(Self::mapping_patterns(mapping)?);
        Ok(reader)
    }

    /// 读取输入文件并映射为 [`RawRecord`](crate::model::data::raw_record::RawRecord) 列表。
    ///
    /// 当 `mapping` 为 `None` 时，读取器不会尝试映射标准字段，
    /// 而是把非空列作为 `extra` 字段写入原始记录。
    ///
    /// # 参数
    /// - `path`：输入文件路径。
    /// - `mapping`：字段映射配置，可为空。
    ///
    /// # 返回值
    /// 返回解析后的原始记录列表。
    ///
    /// # 错误
    /// 当文件读取失败、格式解析失败或严格模式下映射失败时返回错误。
    ///
    /// # 示例
    /// ```rust,no_run
    /// use std::path::Path;
    ///
    /// use beancount_importer_rust::{
    ///     model::config::tabular_options::TabularOptions,
    ///     runtime::reader::tabular::TabularRecordReader,
    /// };
    ///
    /// let reader = TabularRecordReader::new(TabularOptions::default(), 0, true, true);
    /// let records = reader.read_file(Path::new("statement.csv"), None)?;
    /// assert!(!records.is_empty());
    /// # Ok::<(), beancount_importer_rust::error::ImporterError>(())
    /// ```
    pub fn read_file(
        &self,
        path: &Path,
        mapping: Option<&FieldMapping>,
    ) -> ImporterResult<Vec<RawRecord>> {
        let mut records = Vec::new();
        self.visit(path, mapping, &mut |record| {
            records.push(record);
            Ok(())
        })?;
        Ok(records)
    }

    /// 逐行映射。回调失败时停止读取，不再传递后续记录。
    ///
    /// CSV 编码为自动检测时会先验证整份输入。XLSX/XLSM/XLSB 按单元格读取，XLS 仍由 calamine 加载。
    /// 后续行仍可能出错，调用方应在本方法成功返回后再提交外部写入。
    pub fn visit(
        &self,
        path: &Path,
        mapping: Option<&FieldMapping>,
        emit: &mut Emit<'_>,
    ) -> ImporterResult<()> {
        // Internal plans already compiled their mapping. Library callers may
        // reuse one reader with different mappings, so validate per visit.
        let prepared;
        let reader = if self.patterns.is_some() {
            self
        } else {
            self.tabular_options.validate()?;
            prepared = Self {
                patterns: mapping.map(Self::mapping_patterns).transpose()?,
                ..self.clone()
            };
            &prepared
        };
        if Self::is_spreadsheet_path(path) {
            reader.read_spreadsheet(path, mapping, emit)
        } else {
            reader.read_csv(path, mapping, emit)
        }
    }

    /// 判断路径是否为电子表格扩展名。
    ///
    /// 当前支持：`xls`、`xlsx`、`xlsm`、`xlsb`。
    fn is_spreadsheet_path(path: &Path) -> bool {
        path.extension().is_some_and(|ext| {
            ["xls", "xlsx", "xlsm", "xlsb"]
                .iter()
                .any(|suffix| ext.eq_ignore_ascii_case(suffix))
        })
    }

    /// 在“无表头模式”下构建位置列名（`col_0`、`col_1` ...）。
    fn build_positional_headers() -> Vec<String> {
        (0..256).map(|i| format!("col_{i}")).collect()
    }

    /// Whether the mapping contains source column names that can identify a
    /// header row during format-level recovery.
    fn header_columns(mapping: &FieldMapping) -> impl Iterator<Item = &str> {
        mapping
            .specs()
            .map(|(_, spec)| spec.column_name())
            .chain(mapping.extra_fields.values().map(String::as_str))
            .filter(|name| !name.trim().is_empty())
    }

    fn has_header_mapping_columns(mapping: &FieldMapping) -> bool {
        Self::header_columns(mapping).next().is_some()
    }

    fn header_score(&self, mapping: &FieldMapping, row: &[String]) -> usize {
        if legacy::Layout::detect(self.preset.as_deref(), row).is_some() {
            return usize::MAX;
        }
        Self::header_columns(mapping)
            .filter(|name| row.iter().any(|cell| cell == name))
            .count()
    }
}

#[cfg(test)]
mod tests {
    use crate::model::mapping::field_spec::FieldSpec;
    use std::path::Path;

    use crate::model::{
        config::tabular_options::TabularOptions, mapping::field_mapping::FieldMapping,
    };

    use super::TabularRecordReader;

    #[test]
    fn xlsx_header_score_prefers_real_header_row() {
        let reader = TabularRecordReader::new(TabularOptions::default(), 0, true, false);

        let mapping = FieldMapping {
            date: Some(FieldSpec::Simple("date".to_string())),
            amount: Some(FieldSpec::Simple("amount".to_string())),
            payee: Some(FieldSpec::Simple("payee".to_string())),
            ..FieldMapping::default()
        };

        let meta_row = vec!["meta title".to_string(), "".to_string()];
        let header_row = vec![
            "date".to_string(),
            "payee".to_string(),
            "amount".to_string(),
        ];

        let meta_score = reader.header_score(&mapping, &meta_row);
        let header_score = reader.header_score(&mapping, &header_row);

        assert!(header_score > meta_score);
    }

    #[test]
    fn positional_headers_have_fixed_size() {
        let headers = TabularRecordReader::build_positional_headers();
        assert_eq!(headers.len(), 256);
        assert_eq!(headers[0], "col_0");
        assert_eq!(headers[255], "col_255");
    }

    #[test]
    fn spreadsheet_path_detection_supports_xls_and_xlsx() {
        assert!(TabularRecordReader::is_spreadsheet_path(Path::new(
            "statement.xlsx"
        )));
        assert!(TabularRecordReader::is_spreadsheet_path(Path::new(
            "statement.xls"
        )));
        assert!(TabularRecordReader::is_spreadsheet_path(Path::new(
            "statement.xlsm"
        )));
        assert!(!TabularRecordReader::is_spreadsheet_path(Path::new(
            "statement.csv"
        )));
    }

    #[test]
    fn csv_recovers_header_when_configured_skip_line_is_one_row_early() {
        let reader = TabularRecordReader::new(
            TabularOptions {
                flexible: true,
                ..TabularOptions::default()
            },
            23,
            true,
            true,
        );
        let mapping = FieldMapping {
            date: Some(FieldSpec::Simple("交易时间".to_string())),
            amount: Some(FieldSpec::Simple("金额".to_string())),
            date_formats: vec!["%Y/%m/%d %H:%M".to_string()],
            ..FieldMapping::default()
        };

        let records = reader
            .read_file(
                Path::new("testsets/支付宝交易明细测试数据集.csv"),
                Some(&mapping),
            )
            .expect("CSV header recovery should parse the Alipay sample");

        assert_eq!(records.len(), 23);
        assert_eq!(records[0].source_line, 26);
        assert_eq!(records[0].date, chrono::NaiveDate::from_ymd_opt(2026, 3, 1));
    }
}
