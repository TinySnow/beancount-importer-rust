//! 证券记录标准上下文模型。
//!
//! 将 `RawRecord` 中证券转换所需字段集中收敛为单一结构，
//! 以降低下游构建函数的参数复杂度并统一基础校验。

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
    pub fn enrich(self, tx: Transaction) -> ImporterResult<Transaction> {
        enrich(
            tx,
            self.provider,
            &self.rules,
            self.record,
            self.default_payee,
        )
    }

    pub fn amount(&self, error: impl FnOnce() -> String) -> ImporterResult<rust_decimal::Decimal> {
        self.record
            .amount
            .ok_or_else(|| ImporterError::Conversion(error()))
    }

    pub fn narration(&mut self, fallback: &str) -> String {
        self.rules
            .narration
            .take()
            .or(self.record.narration.take())
            .or_else(|| self.record.transaction_type.clone())
            .unwrap_or_else(|| fallback.into())
    }
}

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
