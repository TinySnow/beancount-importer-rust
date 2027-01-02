//! 证券流水到交易对象的统一转换入口。
//!
//! 先执行规则并排除主动忽略的记录，再按原始业务类型分到现金划转、现金收益或证券交易。
//! 纯现金收益优先，防止把分红股数当成卖出数量。

use crate::{
    error::{ImporterError, ImporterResult},
    interface::provider::Provider,
    model::{
        config::provider::ProviderConfig, data::raw_record::RawRecord,
        rule::rule_engine::RuleEngine, transaction::Transaction,
    },
};

use super::{
    context::SecurityRecordContext,
    income::build_cash_income_transaction,
    logic::{TransactionKind, classify_transaction_kind},
    trade::build_security_trade_transaction,
    transfer::build_cash_transfer_transaction,
};

/// 证券类供应商通用转换入口。
///
/// 职责仅包含：
/// 1. 规则匹配与忽略判断；
/// 2. 构建标准证券上下文；
/// 3. 选取转账、分红或持仓分支。持仓分支继续区分普通买卖、逆回购和分拆。
///
/// 该函数返回 `Option<Transaction>`：
/// - `None` 表示被规则忽略；
/// - `Some` 表示成功生成交易。
pub(crate) fn transform_security_record(
    provider: &dyn Provider,
    default_payee: &str,
    record: RawRecord,
    rule_engine: &RuleEngine,
    config: &ProviderConfig,
) -> ImporterResult<Option<Transaction>> {
    let rules = rule_engine.match_for_import(&record, provider.name())?;
    if rules.ignore {
        return Ok(None);
    }

    let kind =
        classify_transaction_kind(record.transaction_type.as_deref(), record.symbol.as_deref());
    let context = SecurityRecordContext {
        date: record
            .date
            .ok_or_else(|| ImporterError::Conversion("Missing trade date".into()))?,
        provider,
        config,
        rules,
        record,
        default_payee: Some(default_payee),
    };
    match kind {
        TransactionKind::CashTransfer => build_cash_transfer_transaction(context),
        TransactionKind::CashIncome => build_cash_income_transaction(context),
        TransactionKind::SecurityTrade => build_security_trade_transaction(context),
    }
    .map(Some)
}
