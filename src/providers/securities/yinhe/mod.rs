//! 银河证券（Yinhe）账单导入适配器。
//!
//! 在复用共享证券转换流水线前，本模块额外处理两类银河特化语义：
//! - 将“债券质押回购融券清算/到期清算”归一化为统一交易类型；
//! - 将“利息归本 + 无证券代码”识别为现金利息流转，并直接构建双分录交易。
//!
//! 其余记录保持通用转换逻辑，避免 Provider 之间重复实现。
//!
//! # 示例
//! ```rust,no_run
//! use beancount_importer_rust::{
//!     interface::provider::Provider,
//!     model::{
//!         config::{global::GlobalConfig, provider::ProviderConfig},
//!         data::raw_record::RawRecord,
//!         rule::{Rule, rule_engine::RuleEngine},
//!     },
//!     providers::securities::yinhe::YinheProvider,
//! };
//!
//! let provider = YinheProvider;
//! assert_eq!(provider.name(), "yinhe");
//! assert_eq!(provider.description(), "Yinhe securities statement importer");
//!
//! let config = ProviderConfig::default();
//! let global = GlobalConfig::default();
//! let provider_rules: [Rule; 0] = [];
//! let rule_engine = RuleEngine::new(&provider_rules, &global);
//! let record = RawRecord::new();
//!
//! let _ = provider.transform(record, &rule_engine, &config)?;
//! # Ok::<(), beancount_importer_rust::error::ImporterError>(())
//! ```

use crate::{
    error::{ImporterError, ImporterResult},
    interface::provider::Provider,
    model::{
        config::provider::ProviderConfig, data::raw_record::RawRecord,
        rule::rule_engine::RuleEngine, transaction::Transaction,
    },
    providers::shared::{cash_transaction, enrich, transform_security_record},
};

const DEFAULT_PAYEE: &str = "Galaxy";

/// 银河“利息归本”交易类型关键字。
const YINHE_INTEREST_ROLLOVER_KEYWORD: &str = "利息归本";
/// 银河“逆回购清算”交易类型关键字。
const YINHE_REPO_SETTLEMENT_KEYWORD: &str = "债券质押回购融券清算";
/// 银河“逆回购到期清算”交易类型关键字。
const YINHE_REPO_MATURE_SETTLEMENT_KEYWORD: &str = "债券质押回购融券到期清算";
/// 共享转换层可识别的逆回购卖出类型。
const NORMALIZED_REPO_SELL_TYPE: &str = "融券购回";

/// 证券代码为空时，“利息归本”按现金利息处理。
fn is_interest_rollover_without_symbol(record: &RawRecord) -> bool {
    record
        .transaction_type
        .as_deref()
        .is_some_and(|s| s.contains(YINHE_INTEREST_ROLLOVER_KEYWORD))
        && record.symbol.as_deref().is_none_or(|s| s.trim().is_empty())
}

/// 将银河特有交易类型归一化到共享语义值。
/// 规则在归一化后匹配，两种清算用语在标准业务类型上都表现为“融券购回”。
fn normalize_yinhe_record(mut record: RawRecord) -> RawRecord {
    if record.transaction_type.as_deref().is_some_and(|value| {
        value.contains(YINHE_REPO_SETTLEMENT_KEYWORD)
            || value.contains(YINHE_REPO_MATURE_SETTLEMENT_KEYWORD)
    }) {
        record.transaction_type = Some(NORMALIZED_REPO_SELL_TYPE.to_string());
    }

    record
}

/// 为银河“利息归本（无证券代码）”记录构建交易。
/// 金额为正记入收益，金额为负记入费用或冲正。
///
/// # 返回值
/// - `Ok(Some(Transaction))`：成功构建交易。
/// - `Ok(None)`：命中规则引擎忽略条件。
///
/// # Errors
/// 当记录缺失 `date` 或 `amount` 时返回 `ImporterError::Conversion`。
fn build_yinhe_interest_rollover_transaction(
    provider: &YinheProvider,
    mut record: RawRecord,
    rule_engine: &RuleEngine,
    config: &ProviderConfig,
) -> ImporterResult<Option<Transaction>> {
    let match_result = rule_engine.match_for_import(&record, provider.name())?;
    if match_result.ignore {
        return Ok(None);
    }

    // 利息归本属于资金变动，缺少交易日或金额无法安全入账。
    let date = record
        .date
        .ok_or_else(|| ImporterError::Conversion("Missing trade date".to_string()))?;
    let amount = record.amount.ok_or_else(|| {
        ImporterError::Conversion("Missing amount for interest rollover".to_string())
    })?;

    let currency = config.cash_currency(record.currency.as_deref());
    let broker_cash_account = crate::providers::shared::securities::broker_cash(config);
    // 先按金额确定默认借贷，再分别应用规则的账户覆盖。
    let (debit, credit) = if amount.is_sign_positive() {
        // 利息账户只决定默认贷方。下方显式的 credit_account 仍可覆盖这次选择。
        let income = match_result
            .repo_interest_account
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| config.securities_repo_interest_account())
            .or(config.default_income_account.as_deref())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Income:Investing:Interest");
        (broker_cash_account.as_str(), income)
    } else {
        let fee = config
            .securities_fee_account()
            .or(config.default_expense_account.as_deref())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Expenses:Investing:Fees");
        (fee, broker_cash_account.as_str())
    };
    // 到这里规则已匹配完，可以取走摘要或业务类型作为说明。
    let narration = match_result
        .narration
        .clone()
        .or(record.narration.take())
        .or(record.transaction_type.take())
        .unwrap_or_else(|| YINHE_INTEREST_ROLLOVER_KEYWORD.into());
    let tx = cash_transaction(
        date,
        narration,
        match_result.debit_account.as_deref().unwrap_or(debit),
        match_result.credit_account.as_deref().unwrap_or(credit),
        amount,
        currency,
    );
    enrich(tx, provider, &match_result, record, Some(DEFAULT_PAYEE)).map(Some)
}

/// 银河证券账单 `Provider`。
///
/// 使用无状态零大小类型（ZST）实现，仅承担银河特化语义分派职责。
pub struct YinheProvider;

impl Provider for YinheProvider {
    /// 返回供应商唯一标识：`"yinhe"`。
    fn name(&self) -> &'static str {
        "yinhe"
    }

    /// 返回供应商描述信息。
    fn description(&self) -> &'static str {
        "Yinhe securities statement importer"
    }

    /// 输出到 source 的平台名，独立于交易对方和内部注册标识。
    fn display_name(&self) -> &'static str {
        "银河证券"
    }

    /// 将一条银河原始记录转换为交易。
    ///
    /// 路由规则：
    /// 1. “利息归本 + 无证券代码” -> 专用利息交易构建逻辑；
    /// 2. 其他记录 -> 银河交易类型归一化后进入共享证券转换层。
    fn transform(
        &self,
        record: RawRecord,
        rule_engine: &RuleEngine,
        config: &ProviderConfig,
    ) -> ImporterResult<Option<Transaction>> {
        if is_interest_rollover_without_symbol(&record) {
            return build_yinhe_interest_rollover_transaction(self, record, rule_engine, config);
        }

        // 常规证券流水在进入共享层前做一次银河术语归一化。
        let record = normalize_yinhe_record(record);
        transform_security_record(self, DEFAULT_PAYEE, record, rule_engine, config)
    }
}

#[cfg(test)]
mod tests;
