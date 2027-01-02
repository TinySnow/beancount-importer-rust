//! 证券记录标准上下文模型。
//!
//! 一行只做一次规则匹配。分支拿到同一份源记录、命中结果和已验证的日期，
//! 构造好过账后再消耗这份上下文，补上共同的展示字段。

use crate::{
    error::{ImporterError, ImporterResult},
    interface::provider::Provider,
    model::{
        config::provider::ProviderConfig, data::raw_record::RawRecord,
        rule::match_result::MatchResult, transaction::Transaction,
    },
    providers::shared::enrich,
};

/// 证券买卖、现金收益和转账共用源记录与已匹配的规则。日期在路由前校验。
pub(super) struct SecurityRecordContext<'a> {
    pub date: chrono::NaiveDate,
    pub record: RawRecord,
    pub rules: MatchResult,
    pub config: &'a ProviderConfig,
    pub provider: &'a dyn Provider,
    pub default_payee: Option<&'a str>,
}

impl SecurityRecordContext<'_> {
    /// 消耗本行上下文并应用展示规则。此后不应再由这些字段反推交易金额。
    pub fn enrich(self, tx: Transaction) -> ImporterResult<Transaction> {
        enrich(
            tx,
            self.provider,
            &self.rules,
            self.record,
            self.default_payee,
        )
    }

    /// 转账和现金收益必须有原始金额，缺失时才调用分支提供的错误说明函数。
    pub fn amount(&self, error: impl FnOnce() -> String) -> ImporterResult<rust_decimal::Decimal> {
        self.record
            .amount
            .ok_or_else(|| ImporterError::Conversion(error()))
    }

    /// 取出一次性使用的摘要，依次尝试规则、账单摘要、业务类型和分支兜底文案。
    pub fn narration(&mut self, fallback: &str) -> String {
        self.rules
            .narration
            .take()
            .or(self.record.narration.take())
            .or_else(|| self.record.transaction_type.clone())
            .unwrap_or_else(|| fallback.into())
    }
}

/// 为分支测试构造已通过日期校验且没有命中规则的银河记录。
#[cfg(test)]
pub(super) fn sample(record: RawRecord, config: &ProviderConfig) -> SecurityRecordContext<'_> {
    SecurityRecordContext {
        provider: &crate::providers::securities::yinhe::YinheProvider,
        default_payee: Some("Galaxy"),
        date: record.date.unwrap(),
        rules: MatchResult::default(),
        config,
        record,
    }
}
