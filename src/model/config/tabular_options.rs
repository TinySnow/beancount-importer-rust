//! 表格解析配置模型。
//!
//! 本模块定义 CSV/电子表格导入共用的解析参数。
//! 这些选项主要控制分隔文本的读取。工作簿中的列位置来自单元格坐标，
//! 但有些扩展名为 .xls 的文件实际是制表符文本，需要靠分隔符配置配合识别。
//!
//! `flexible` 让不等宽记录有机会进入映射层。例如行尾多一个空格子可以修正，
//! 真正缺列的记录仍可能被拒绝。严格度由导入任务独立控制。
//!
//! # 示例
//! ```rust
//! use beancount_importer_rust::model::config::tabular_options::TabularOptions;
//!
//! let options = TabularOptions::default();
//! assert_eq!(options.delimiter, ',');
//! assert_eq!(options.quote, '"');
//! assert_eq!(options.encoding, "UTF-8");
//! assert!(!options.flexible);
//! assert!(options.comment.is_none());
//! ```

use serde::{Deserialize, Serialize};

/// 表格解析选项（CSV/电子表格共用）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TabularOptions {
    /// 分隔符（默认为逗号）
    pub delimiter: char,

    /// 引号字符
    pub quote: char,

    /// 是否允许不等长记录
    pub flexible: bool,

    /// 文件编码（默认 UTF-8）
    pub encoding: String,

    /// 注释前缀
    pub comment: Option<char>,
}

impl Default for TabularOptions {
    /// 创建表格解析配置默认实例。
    fn default() -> Self {
        Self {
            delimiter: ',',
            quote: '"',
            flexible: false,
            encoding: "UTF-8".to_string(),
            comment: None,
        }
    }
}

impl TabularOptions {
    /// 在读取账单前核对编码和控制字符。CSV 解析器按单字节识别分隔符、引号与注释前缀，
    /// 因此它们必须是互不相同的 ASCII 字符，也不能占用回车、换行或空字节。
    pub fn validate(&self) -> crate::error::ImporterResult<()> {
        use crate::error::ImporterError;
        let encoding = self.encoding.trim();
        if !encoding.eq_ignore_ascii_case("auto")
            && encoding_rs::Encoding::for_label(encoding.as_bytes()).is_none()
        {
            return Err(ImporterError::Config(format!(
                "unknown tabular_options.encoding '{encoding}'"
            )));
        }
        if matches!(self.delimiter, '\r' | '\n' | '\0')
            || matches!(self.quote, '\r' | '\n' | '\0')
            || !self.delimiter.is_ascii()
            || !self.quote.is_ascii()
            || self.delimiter == self.quote
            || self.comment.is_some_and(|ch| {
                !ch.is_ascii() || [self.delimiter, self.quote, '\r', '\n', '\0'].contains(&ch)
            })
        {
            return Err(ImporterError::Config("tabular_options delimiter, quote and comment must be distinct ASCII characters, excluding newline and NUL".into()));
        }

        Ok(())
    }
}
