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
//! 全局和供应商共用这组字段。可选值用于区分“此处没给，继续向上找”和“此处已指定”。
//! 运行时使用的 `default_asset_account` 等字段由加载器填充，不能直接作为 YAML 的平铺键。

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
    /// 清理币种两端的空白，空串按未配置处理，以便继承上层默认值。
    pub(super) fn currency(&self) -> Option<String> {
        self.currency
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    }
}
