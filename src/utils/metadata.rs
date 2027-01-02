//! 元数据键名规范化工具。
//!
//! 把交易状态、订单号等不同来源的列名整理成统一展示键。
//!
//! 先在读取 YAML 时检查完全重名的键，再按语义检查别名。例如同一规则里
//! 的 `method` 和 `payment_method` 都指支付方式，值不同就无法确定意图。
//! 不同规则之间可以按执行顺序覆盖，不能提前把所有规则合成一个无序表。
//!
//! # 示例
//! ```rust
//! use beancount_importer_rust::utils::metadata::normalize_metadata_key;
//!
//! assert_eq!(normalize_metadata_key("alipay", "交易状态"), "status");
//! assert_eq!(normalize_metadata_key("wechat", "payment_method"), "method");
//! ```

use crate::error::{ImporterError, ImporterResult};
use std::collections::{HashMap, hash_map::DefaultHasher};
use std::hash::{Hash, Hasher};

/// 在同一来源内加入一个值。相同键和值可合并，异值立即报错，避免遍历顺序决定账单内容。
pub(crate) fn insert_unique<T: PartialEq>(
    map: &mut HashMap<String, T>,
    key: String,
    value: T,
) -> ImporterResult<()> {
    use std::collections::hash_map::Entry;
    match map.entry(key) {
        Entry::Occupied(old) if old.get() != &value => Err(ImporterError::Conversion(format!(
            "conflicting metadata aliases for {}",
            old.key()
        ))),
        slot => {
            slot.or_insert(value);
            Ok(())
        }
    }
}

/// 独立整理单条规则的展示字段。预检和实际导入共用，保证同样的别名不会得出不同结论。
pub(crate) fn rule_metadata(
    provider: &str,
    metadata: &HashMap<String, String>,
) -> ImporterResult<HashMap<String, String>> {
    let mut normalized = HashMap::with_capacity(metadata.len());
    for (key, value) in metadata {
        insert_unique(
            &mut normalized,
            normalize_metadata_key(provider, key),
            value.clone(),
        )?;
    }
    Ok(normalized)
}

/// serde's default HashMap visitor silently drops earlier duplicate keys.
/// 在反序列化时逐对读取键值。先交给普通哈希表会让后一个同名键直接覆盖前者，
/// 之后就无法区分相同声明和两份矛盾的配置。
pub(crate) fn unique_fields<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<HashMap<String, String>, D::Error> {
    struct Fields;
    impl<'de> serde::de::Visitor<'de> for Fields {
        type Value = HashMap<String, String>;
        /// 向 YAML 解析器说明这里期望一组键值对。
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a field mapping")
        }
        /// 边读边核对原始键。此时表头仍未知，不能提前决定旧式映射的方向。
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut input: A,
        ) -> Result<Self::Value, A::Error> {
            let mut fields = HashMap::new();
            while let Some((key, value)) = input.next_entry()? {
                insert_unique(&mut fields, key, value).map_err(serde::de::Error::custom)?;
            }
            Ok(fields)
        }
    }
    deserializer.deserialize_map(Fields)
}

/// 将供应商元数据键规范化为便于迁移的英文键名。
///
/// 主要目标：与 double-entry-generator 风格键名保持兼容。
///
/// # 参数
/// - `provider` 预留来源标识，目前各平台使用相同别名表。
/// - `raw_key`：原始字段名。
///
/// # 返回值
/// 规范化后的键名，保证非空。
///
/// # 示例
/// ```rust
/// use beancount_importer_rust::utils::metadata::normalize_metadata_key;
///
/// assert_eq!(normalize_metadata_key("alipay", "交易分类"), "txType");
/// assert_eq!(normalize_metadata_key("futu", "交易分类"), "txType");
/// ```
pub fn normalize_metadata_key(_provider: &str, raw_key: &str) -> String {
    let key = raw_key.trim();
    if key.is_empty() {
        return "meta".to_string();
    }

    if let Some(mapped) = map_key(key) {
        return mapped.to_string();
    }

    let canonical = ensure_beancount_metadata_key(key);
    // 对计算字段再忽略大小写比较，避免缩写、下划线等写法绕过后面的保留字段检查。
    match canonical.to_ascii_lowercase().as_str() {
        "grosspnl" => "grossPnl".into(),
        "netpnl" => "netPnl".into(),
        "feetotal" => "feeTotal".into(),
        "fee" => "fee".into(),
        "tax" => "tax".into(),
        "symbol" => "symbol".into(),
        "source" => "source".into(),
        _ => canonical,
    }
}

/// 确保元数据键是 Beancount 可接受的 ASCII 标识符。
///
/// 无法转换的键使用 `meta_xxxxxxxx` 形式的短哈希。该值用于生成可打印的名字，
/// 不能据此断定原名唯一，也不保证换 Rust 版本后仍得到相同结果。
///
/// # 示例
/// ```rust
/// use beancount_importer_rust::utils::metadata::ensure_beancount_metadata_key;
///
/// assert_eq!(ensure_beancount_metadata_key("payment_method"), "paymentMethod");
/// assert!(ensure_beancount_metadata_key("未知字段").starts_with("meta_"));
/// ```
pub fn ensure_beancount_metadata_key(raw_key: &str) -> String {
    let raw = raw_key.trim();
    if raw.is_empty() {
        return "meta".to_string();
    }

    if let Some(converted) = to_lower_camel_ascii(raw) {
        return converted;
    }

    let mut hasher = DefaultHasher::new();
    raw.hash(&mut hasher);
    format!("meta_{:08x}", hasher.finish() as u32)
}

/// 对常见供应商字段进行语义映射，返回规范化的英文键名。
fn map_key(raw_key: &str) -> Option<&'static str> {
    match raw_key {
        "交易状态" | "状态" => return Some("status"),
        "来源" | "交易来源" => return Some("source"),
        "交易分类" | "分类" => return Some("txType"),
        "收/支" | "收支" => return Some("type"),
        "交易时间" | "支付时间" | "付款时间" => return Some("payTime"),
        "收/付款方式" | "支付方式" | "付款方式" | "收款方式" => {
            return Some("method");
        }
        "交易订单号" | "订单号" | "交易流水号" | "流水号" => {
            return Some("orderId");
        }
        "商家订单号" => return Some("merchantId"),
        "交易对方" | "交易对手" | "对方" => return Some("peer"),
        "对方账号" | "对手账户" => return Some("peerAccount"),
        "商品说明" => return Some("item"),
        "备注" => return Some("note"),
        "金额" | "金额(元)" | "金额（元）" => return Some("amount"),
        "币种" => return Some("currency"),
        _ => {}
    }

    let lower = raw_key.to_ascii_lowercase();
    match lower.as_str() {
        "status" | "transactionstatus" | "transaction_status" | "trade_status" => Some("status"),
        "source" | "tradesource" | "trade_source" => Some("source"),
        "txtype"
        | "tx_type"
        | "transactiontype"
        | "transaction_type"
        | "transactioncategory"
        | "transaction_category"
        | "category" => Some("txType"),
        "type" | "inout" | "in_out" | "incomeexpense" | "income_expense" | "direction" => {
            Some("type")
        }
        "paytime" | "pay_time" | "transactiontime" | "transaction_time" | "tradetime"
        | "trade_time" | "paymenttime" | "payment_time" => Some("payTime"),
        "method" | "paymethod" | "pay_method" | "paymentmethod" | "payment_method" => {
            Some("method")
        }
        "orderid"
        | "order_id"
        | "transactionorderid"
        | "transaction_order_id"
        | "reference"
        | "transactionid"
        | "transaction_id" => Some("orderId"),
        "merchantid" | "merchant_id" | "merchantorderid" | "merchant_order_id"
        | "merchantorderno" | "merchant_order_no" => Some("merchantId"),
        "peer" | "payee" => Some("peer"),
        "peeraccount" | "peer_account" | "payeeaccount" | "payee_account" => Some("peerAccount"),
        "remark" | "memo" | "comment" | "note" => Some("note"),
        "amount" => Some("amount"),
        "currency" => Some("currency"),
        _ => None,
    }
}

/// 将 ASCII 文本转换为 lowerCamelCase 标识符。
///
/// 非 ASCII 输入返回 `None`，由外层逻辑决定回退策略。
fn to_lower_camel_ascii(raw: &str) -> Option<String> {
    if !raw.is_ascii() {
        return None;
    }

    let mut output = String::new();
    let mut make_upper = false;

    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            let normalized = if output.is_empty() {
                ch.to_ascii_lowercase()
            } else if make_upper {
                make_upper = false;
                ch.to_ascii_uppercase()
            } else {
                ch
            };
            output.push(normalized);
        } else if !output.is_empty() {
            // 分隔符后的下一个字母转大写，实现 `snake_case` -> `snakeCase`。
            make_upper = true;
        }
    }

    if output.is_empty() {
        return None;
    }

    // Beancount 元数据键不能以数字开头，前置下划线兜底。
    if output.as_bytes()[0].is_ascii_digit() {
        output.insert(0, '_');
    }

    Some(output)
}

#[cfg(test)]
mod tests {
    use super::{ensure_beancount_metadata_key, normalize_metadata_key};

    /// 常用中文列名应产生约定的英文键。
    #[test]
    fn maps_required_chinese_metadata_keys() {
        assert_eq!(normalize_metadata_key("alipay", "交易状态"), "status");
        assert_eq!(normalize_metadata_key("alipay", "来源"), "source");
        assert_eq!(normalize_metadata_key("alipay", "收/支"), "type");
        assert_eq!(normalize_metadata_key("alipay", "交易时间"), "payTime");
        assert_eq!(normalize_metadata_key("alipay", "交易订单号"), "orderId");
        assert_eq!(normalize_metadata_key("alipay", "商家订单号"), "merchantId");
    }

    /// 相同交易分类在不同来源采用同一展示键。
    #[test]
    fn maps_category_uniformly_across_providers() {
        assert_eq!(normalize_metadata_key("alipay", "交易分类"), "txType");
        assert_eq!(normalize_metadata_key("futu", "交易分类"), "txType");
    }

    /// 对方名称和账号不能因为近义词推断而混为一列。
    #[test]
    fn peer_key_mapping_is_strict() {
        assert_eq!(normalize_metadata_key("wechat", "交易对方"), "peer");
        assert_eq!(normalize_metadata_key("wechat", "对方账号"), "peerAccount");

        assert_eq!(
            normalize_metadata_key("wechat", "counterparty"),
            "counterparty"
        );
        assert_eq!(
            normalize_metadata_key("wechat", "counterpartyAccount"),
            "counterpartyAccount"
        );
    }

    /// 自定义键回退后仍应符合标识符约定。
    #[test]
    fn fallback_keeps_ascii_identifier_valid() {
        assert_eq!(
            ensure_beancount_metadata_key("payment_method"),
            "paymentMethod"
        );
        assert!(ensure_beancount_metadata_key("未知字段").starts_with("meta_"));
    }
}
