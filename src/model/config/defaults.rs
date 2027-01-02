//! 通用默认值配置（`default:` 分组）。
//!
//! 该结构用于承载 YAML 中的：
//!
//! ```yaml
//! default:
//!   asset_account: "Assets:..."
//!   expense_account: "Expenses:..."
//!   income_account: "Income:..."
//!   currency: "CNY"
//! ```
//!
//! 该分组仅接受新格式字段，不再兼容历史平铺字段命名。

use serde::{Deserialize, Serialize};

/// 通用默认字段分组。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct CommonDefaultsConfig {
    /// 默认资产账户。
    pub asset_account: Option<String>,

    /// 默认支出账户。
    pub expense_account: Option<String>,

    /// 默认收入账户。
    pub income_account: Option<String>,

    /// 默认币种。
    pub currency: Option<String>,
}

impl CommonDefaultsConfig {
    pub(super) fn currency(&self) -> Option<String> {
        self.currency
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    }
}
