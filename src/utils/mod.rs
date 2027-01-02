//! 通用工具模块。
//!
//! 解析账单先看 [`encoding`]、[`decimal`] 和 [`time`]。通用 [`date`] 解析较宽松，
//! 表格读取器还要按映射里的格式优先级处理日期。[`currency`] 处理币种写法，
//! [`currency_kind`] 判断是否属于已知法币，这两步回答不同问题。
//!
//! [`metadata`] 统一展示键和重复值校验。这里的工具不选择账户，也不根据备注推断交易金额。
//!
//! # 示例
//! ```rust
//! use beancount_importer_rust::utils::{currency, decimal};
//!
//! assert_eq!(currency::normalize_cash_currency(Some("人民币")), "CNY");
//! assert_eq!(decimal::parse_decimal("¥1,234.56").is_some(), true);
//! ```

pub mod currency;
pub mod currency_kind;
pub mod date;
pub mod decimal;
pub mod encoding;
pub mod init;
pub mod metadata;
pub mod text;
pub mod time;
