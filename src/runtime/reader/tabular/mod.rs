//! 表格读取入口。CSV 和工作簿分别识别表头，共用一套字段映射和错误处理。
//!
//! 表头有两个用途。先用映射列名确认从哪里开始读，再把每个字段绑定到固定的列位置。
//! 无表头时用 `col_0` 到 `col_255` 作为列名，首个非空数据行决定实际宽度。
//!
//! 每行带着源文件的物理行号通过回调交给上层。跳过说明、空行或汇总行不应重排行号。
//! 旧版模板只对允许自动识别的内置来源生效，显式映射由调用者负责。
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

/// 格式层交给映射层的一行。行号从 1 开始，单元格下标从 0 开始，空列仍占位置。
#[derive(Default)]
struct RowData {
    line_no: usize,
    cells: Vec<String>,
}

/// 每成功映射一行就移交所有权。回调返回错误时必须立刻停止，不能降级成坏行警告。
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
    /// 诊断用的供应商标识。即使用户自定义了映射也可以保留它。
    pub(in crate::runtime) provider: Option<String>,
    /// 允许识别旧表头的内置模板名，与仅用于日志的供应商名分开。
    preset: Option<String>,
    /// 预检阶段已编译的提取正则。空表表示已校验但没有正则，None 表示本次访问时再处理。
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

    /// 为固定映射准备可复用的读取器。在批量提交前就能发现非法字符选项和提取正则。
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

    /// 读取输入文件并映射为 [`RawRecord`] 列表。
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
        // 内部任务的列映射已固定。库调用者可给同一个读取器换映射，
        // 因此每次访问都要按当前参数校验，不能复用上次调用的提取正则。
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

    /// 列出可用于寻找表头的标准来源列和扩展来源列，空白名称不参与打分。
    fn header_columns(mapping: &FieldMapping) -> impl Iterator<Item = &str> {
        mapping
            .specs()
            .map(|(_, spec)| spec.column_name())
            .chain(mapping.extra_fields.values().map(String::as_str))
            .filter(|name| !name.trim().is_empty())
    }

    /// 没有任何候选列名时无法判断哪一行更像表头，只能采用配置位置。
    fn has_header_mapping_columns(mapping: &FieldMapping) -> bool {
        Self::header_columns(mapping).next().is_some()
    }

    /// 按映射项计数，要求单元格完整相等。已识别的旧表结构优先于普通的局部匹配。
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

    /// 多个候选中优先采用匹配列更多的实际表头。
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

    /// 无表头时位置列数量固定，防止下标约定漂移。
    #[test]
    fn positional_headers_have_fixed_size() {
        let headers = TabularRecordReader::build_positional_headers();
        assert_eq!(headers.len(), 256);
        assert_eq!(headers[0], "col_0");
        assert_eq!(headers[255], "col_255");
    }

    /// 校验工作簿扩展名走对应的读取路径。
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

    /// 配置提前一行时重新扫描找到实际 CSV 表头。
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
