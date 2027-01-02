//! 币种类别判定工具。
//!
//! 这是一份精确匹配大写代码的有限名单。写出器据此选择开户限制和商品声明。
//! 历史回放还要看成本标记，例如带成本的 CAD 可能是同名证券，不能一律当现金跳过。

/// 判断给定代码是否应视为“法币现金”。
///
/// # 参数
/// - `currency`：币种或商品代码（例如 `CNY`、`USD`、`SEC_159915`）。
///
/// # 返回值
/// - `true`：属于法币现金白名单；
/// - `false`：不在白名单内。
pub fn is_fiat_currency(currency: &str) -> bool {
    matches!(
        currency,
        "CNY" | "USD" | "HKD" | "EUR" | "JPY" | "GBP" | "SGD" | "CHF" | "AUD" | "CAD"
    )
}
