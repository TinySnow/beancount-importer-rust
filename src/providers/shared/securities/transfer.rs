//! 银证现金划转分录构建。
//!
//! 负责“银行 <-> 券商”纯现金划转场景，不涉及证券持仓变动。

use crate::{
    error::ImporterResult, model::transaction::Transaction, providers::shared::cash_transaction,
};

use super::{
    DEFAULT_TRANSFER_ASSET_ACCOUNT,
    context::SecurityRecordContext,
    logic::{Direction, broker_cash, infer_transfer_direction},
};

/// 构建“券商 <-> 银行”现金划转交易。
///
/// 划转方向可被规则中的 `debit_account` / `credit_account` 覆盖。
/// 若规则未覆盖，则使用 Provider 配置或模块默认账户。
pub(super) fn build_cash_transfer_transaction(
    mut ctx: SecurityRecordContext,
) -> ImporterResult<Transaction> {
    let transfer_amount = ctx.amount(|| "Missing transfer amount for cash transfer".into())?;
    let narration = ctx.narration("Broker transfer");
    let record = &mut ctx.record;
    let direction = infer_transfer_direction(record.transaction_type.as_deref(), transfer_amount);
    let broker_cash_account = broker_cash(ctx.config);
    // 先使用规则覆盖账户，再回落到 provider 默认账户。
    let (debit, credit) = if direction == Direction::In {
        (broker_cash_account.as_str(), DEFAULT_TRANSFER_ASSET_ACCOUNT)
    } else {
        (DEFAULT_TRANSFER_ASSET_ACCOUNT, broker_cash_account.as_str())
    };
    let tx = cash_transaction(
        ctx.date,
        narration,
        ctx.rules.debit_account.as_deref().unwrap_or(debit),
        ctx.rules.credit_account.as_deref().unwrap_or(credit),
        transfer_amount,
        ctx.config.cash_currency(record.currency.as_deref()),
    );
    record.payee = record.payee.take().or(record.transaction_type.take());
    ctx.default_payee = None;
    ctx.enrich(tx)
}

#[cfg(test)]
mod tests {

    use chrono::NaiveDate;
    use rust_decimal_macros::dec;

    use super::super::context::sample;
    use super::build_cash_transfer_transaction;
    use crate::model::{
        config::provider::{ProviderConfig, SecuritiesAccountsConfig},
        data::raw_record::RawRecord,
    };

    #[test]
    fn uses_explicit_securities_cash_account_for_cash_transfer() {
        let config = ProviderConfig {
            default_asset_account: Some("Assets:Broker:Galaxy:Securities".to_string()),
            securities_accounts: SecuritiesAccountsConfig {
                cash_account: Some("Assets:Invest:Broker:Galaxy:Cash".to_string()),
                ..SecuritiesAccountsConfig::default()
            },
            ..ProviderConfig::default()
        };

        let row = RawRecord {
            date: NaiveDate::from_ymd_opt(2026, 3, 1),
            amount: Some(dec!(1000)),
            transaction_type: Some("in".to_string()),
            ..Default::default()
        };

        let tx = build_cash_transfer_transaction(sample(row, &config))
            .expect("cash transfer should build");

        let has_custom_cash_account = tx
            .postings
            .iter()
            .any(|posting| posting.account == "Assets:Invest:Broker:Galaxy:Cash");
        assert!(has_custom_cash_account);
    }
}
