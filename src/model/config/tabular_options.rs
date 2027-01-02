//! 表格解析配置模型。
//!
//! 本模块定义 CSV/电子表格导入共用的解析参数。
//! 这些参数可由供应商配置覆盖，用于适配不同导出模板。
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
    /// Validate before opening any file, for both the CLI and library.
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
