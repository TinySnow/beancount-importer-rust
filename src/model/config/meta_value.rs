//! 元数据值模型。
//!
//! 本模块定义可挂载到交易或过账元数据中的值类型，并提供统一的显示格式。
//! 类型设计对齐 Beancount 元数据常见值：字符串、数值、布尔、日期和金额。
//!
//! 类型决定账本里的写法。字符串会加引号，十进制金额和布尔值按各自的语法输出。
//! 例如规则写入的“0”是展示文本，结算计算出的零则是可参与数值查询的数字。
//!
//! # 示例
//! ```rust
//! use beancount_importer_rust::model::config::meta_value::MetaValue;
//! use chrono::NaiveDate;
//! use rust_decimal::Decimal;
//!
//! let date = MetaValue::Date(NaiveDate::from_ymd_opt(2026, 4, 5).unwrap());
//! let number = MetaValue::Number(Decimal::from_str_exact("12.50").unwrap());
//!
//! assert_eq!(date.to_string(), "2026-04-05");
//! assert_eq!(number.to_string(), "12.50");
//! ```

use std::fmt;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::model::account::amount::Amount;

/// 元数据值类型。
///
/// 采用 `#[serde(untagged)]` 以便在 YAML/TOML/JSON 中保持简洁写法：
/// 同一个字段可直接反序列化为不同基础类型。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum MetaValue {
    /// 字符串值，渲染时会自动加双引号。
    String(String),
    /// 数值（高精度十进制）。
    Number(rust_decimal::Decimal),
    /// 布尔值，渲染为 `TRUE` 或 `FALSE`。
    Bool(bool),
    /// 日期值，渲染格式为 `%Y-%m-%d`。
    Date(NaiveDate),
    /// 金额值，沿用 [`Amount`] 的显示格式。
    Amount(Amount),
}

/// 引用原字符串，按需写出转义片段。交易对方、摘要和元数据共用，避免长文本被多次完整复制。
pub(crate) struct Escaped<'a>(pub &'a str);

impl fmt::Display for Escaped<'_> {
    /// 只转义反斜杠、引号、换行和回车。外围的双引号由调用者根据字段语法添加。
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut start = 0;
        for (i, b) in self.0.bytes().enumerate() {
            let escaped = match b {
                b'\\' => "\\\\",
                b'"' => "\\\"",
                b'\n' => "\\n",
                b'\r' => "\\r",
                _ => continue,
            };
            // 要替换的字符都是单字节 ASCII，切在这些位置一定不会把多字节中文字符截成两半。
            f.write_str(&self.0[start..i])?;
            f.write_str(escaped)?;
            start = i + 1;
        }
        // 最后一个转义符到文本末尾还剩一段。完全没有特殊字符时这里直接写出原文。
        f.write_str(&self.0[start..])
    }
}

impl fmt::Display for MetaValue {
    /// 按 Beancount 友好的文本格式输出元数据值。
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MetaValue::String(s) => write!(f, "\"{}\"", Escaped(s)),
            MetaValue::Number(n) => write!(f, "{}", n),
            MetaValue::Bool(b) => write!(f, "{}", if *b { "TRUE" } else { "FALSE" }),
            MetaValue::Date(d) => write!(f, "{}", d.format("%Y-%m-%d")),
            MetaValue::Amount(a) => write!(f, "{}", a),
        }
    }
}
