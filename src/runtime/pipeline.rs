//! Transform rows, settle positions in chronological order and annotate profit.
use log::{info, warn};

use crate::{
    error::{ImporterError, ImporterResult},
    interface::provider::Provider,
    model::{
        config::provider::ProviderConfig, data::raw_record::RawRecord,
        rule::rule_engine::RuleEngine, transaction::Transaction,
    },
};

use super::{
    inventory::{load_seed_inventory_from_files, resolve_inferred_cost_postings_with_inventory},
    pnl::annotate_trade_profit_metadata,
    sorting::sort_transactions_for_output,
};

pub(crate) fn transform_records(
    provider: &dyn Provider,
    mut raw_records: Vec<RawRecord>,
    rule_engine: &RuleEngine,
    provider_config: &ProviderConfig,
    strict_mode: bool,
    booking_method: Option<&str>,
) -> ImporterResult<Vec<Transaction>> {
    // Orders can be alphanumeric and rules can overwrite display metadata.
    // For positions, sort by source timestamps with stable file order on ties.
    let positions = raw_records.iter().any(|r| r.symbol.is_some());
    if positions {
        raw_records.sort_by_cached_key(|r| {
            let commission = ["commissionDate", "commission_date", "entrustDate"]
                .iter()
                .find_map(|k| {
                    r.extra
                        .get(*k)
                        .and_then(|s| super::sorting::parse_flexible_date(s))
                });
            (
                r.date,
                commission.unwrap_or(r.date.unwrap_or_default()),
                r.executed_at,
            )
        });
    }
    let mut transactions = Vec::with_capacity(raw_records.len());
    let (mut ignored, mut failed) = (0, 0);
    for (index, row) in raw_records.into_iter().enumerate() {
        let line = if row.source_line == 0 {
            index + 1
        } else {
            row.source_line
        };
        match provider.transform(row, rule_engine, provider_config) {
            Ok(Some(tx)) => transactions.push(tx),
            Ok(None) => ignored += 1,
            Err(error) => {
                let error = ImporterError::Parse {
                    line,
                    message: format!("stage=transform provider={} {error}", provider.name()),
                };
                if strict_mode {
                    return Err(error);
                }
                failed += 1;
                warn!("{error}");
            }
        }
    }
    info!(
        "stage=transform provider={} imported={} ignored={ignored} failed={failed}",
        provider.name(),
        transactions.len()
    );
    if transactions.is_empty() {
        return Err(ImporterError::Conversion(format!(
            "stage=transform no transactions to write, ignored={ignored} failed={failed}, check ignore rules and mapping"
        )));
    }
    if !positions {
        sort_transactions_for_output(&mut transactions);
    }
    if transactions.iter().any(|tx| {
        tx.postings
            .iter()
            .any(|p| p.inferred_cost || p.cost.is_some())
    }) {
        let method = booking_method.unwrap_or("FIFO");
        if method.eq_ignore_ascii_case("FIFO") {
            let mut inventory = load_seed_inventory_from_files(
                &provider_config.inventory_seed_files,
                &provider_config.inventory_seed_exclude_dirs,
                transactions.first().map(|tx| tx.date),
            )?;
            resolve_inferred_cost_postings_with_inventory(&mut transactions, &mut inventory)?;
        }
        annotate_trade_profit_metadata(&mut transactions)?;
    }
    Ok(transactions)
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;

    use crate::{
        error::{ImporterError, ImporterResult},
        interface::provider::Provider,
        model::{
            config::{global::GlobalConfig, provider::ProviderConfig},
            data::raw_record::RawRecord,
            rule::rule_engine::RuleEngine,
            transaction::Transaction,
        },
    };

    use super::transform_records;

    /// 测试桩：任何 `transform` 调用都返回转换失败。
    struct AlwaysFailProvider;

    impl Provider for AlwaysFailProvider {
        fn name(&self) -> &'static str {
            "always-fail"
        }

        fn transform(
            &self,
            _record: RawRecord,
            _rule_engine: &RuleEngine,
            _config: &ProviderConfig,
        ) -> ImporterResult<Option<Transaction>> {
            Err(ImporterError::Conversion("mock failure".to_string()))
        }
    }

    /// 测试桩：任何 `transform` 调用都返回固定成功交易。
    struct AlwaysPassProvider;

    impl Provider for AlwaysPassProvider {
        fn name(&self) -> &'static str {
            "always-pass"
        }

        fn transform(
            &self,
            _record: RawRecord,
            _rule_engine: &RuleEngine,
            _config: &ProviderConfig,
        ) -> ImporterResult<Option<Transaction>> {
            Ok(Some(Transaction::new(
                NaiveDate::from_ymd_opt(2025, 1, 1).expect("valid date"),
                "ok",
            )))
        }
    }

    #[test]
    fn strict_mode_returns_error_on_transform_failure() {
        let provider = AlwaysFailProvider;
        let records = vec![RawRecord::new()];
        let global = GlobalConfig::default();
        let rule_engine = RuleEngine::new(&[], &global);
        let provider_config = ProviderConfig::default();

        let result = transform_records(
            &provider,
            records,
            &rule_engine,
            &provider_config,
            true,
            None,
        );
        assert!(result.is_err());
    }

    #[test]
    fn non_strict_mode_rejects_total_failure() {
        let provider = AlwaysFailProvider;
        let records = vec![RawRecord::new()];
        let global = GlobalConfig::default();
        let rule_engine = RuleEngine::new(&[], &global);
        let provider_config = ProviderConfig::default();

        assert!(
            transform_records(
                &provider,
                records,
                &rule_engine,
                &provider_config,
                false,
                None
            )
            .is_err()
        );
    }

    #[test]
    fn transform_pipeline_keeps_successful_records() {
        let provider = AlwaysPassProvider;
        let records = vec![RawRecord::new(), RawRecord::new()];
        let global = GlobalConfig::default();
        let rule_engine = RuleEngine::new(&[], &global);
        let provider_config = ProviderConfig::default();

        let result = transform_records(
            &provider,
            records,
            &rule_engine,
            &provider_config,
            true,
            None,
        )
        .expect("transform should succeed");

        assert_eq!(result.len(), 2);
    }
}
