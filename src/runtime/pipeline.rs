//! Transform rows, settle positions in chronological order and annotate profit.
use log::{info, warn};

use crate::{
    error::{ImporterError, ImporterResult},
    interface::provider::Provider,
    model::{
        data::raw_record::RawRecord, rule::rule_engine::RuleEngine, transaction::FinancialEvent,
    },
};

use super::{
    config_loader::LoadedConfig,
    inventory::{resolve_inferred_cost_postings_with_inventory, seed::loader::replay},
    pnl::annotate_trade_profit_metadata,
    sorting::{TradeRows, cash_key},
    writer::beancount_writer::Ledger,
};

/// Cash flows can be transformed immediately. Only a mapping with a symbol
/// can introduce positions, whose timestamps must be sorted before conversion.
pub(super) fn transform_records(
    provider: &dyn Provider,
    loaded: &LoadedConfig,
    read: impl FnOnce(&mut dyn FnMut(RawRecord) -> ImporterResult<()>) -> ImporterResult<()>,
) -> ImporterResult<Ledger> {
    let engine = RuleEngine::new(&loaded.provider.rules, &loaded.global);
    let mut ledger = Ledger::new(loaded.output.clone());
    let mut inventory = None;
    let mut cutoff = None;
    let fifo = loaded
        .output
        .booking_method
        .as_deref()
        .is_none_or(|m| m.eq_ignore_ascii_case("FIFO"));
    let (mut ignored, mut failed) = (0, 0);
    let mut index = 0;
    let mut unmatched = Vec::new();
    let mut transform = |row: RawRecord, positions: bool| {
        index += 1;
        let line = if row.source_line == 0 {
            index
        } else {
            row.source_line
        };
        let key = (!positions).then(|| cash_key(&row));
        match provider.transform(row, &engine, &loaded.provider) {
            Ok(Some(mut tx)) => {
                // The first accepted transaction sets the seed cutoff, even if it
                // is a transfer. Do not open seed ledgers for cash-only imports.
                cutoff.get_or_insert(tx.date);
                if tx
                    .postings
                    .iter()
                    .any(|p| p.inferred_cost || p.cost.is_some())
                {
                    let split = matches!(tx.event(), Some(FinancialEvent::Split { .. }));
                    if split && !fifo {
                        return Err(ImporterError::Conversion("split requires FIFO".into())
                            .at_row("inventory", line));
                    }
                    if loaded.output.account_prefix.is_some() {
                        for posting in &mut tx.postings {
                            if let std::borrow::Cow::Owned(account) =
                                loaded.output.render_account(&posting.account)
                            {
                                posting.account = account;
                            }
                        }
                    }
                    let trade = std::slice::from_mut(&mut tx);
                    if fifo {
                        let state = match &mut inventory {
                            Some(state) => state,
                            None => inventory.insert(replay(&loaded.seeds, cutoff)?),
                        };
                        resolve_inferred_cost_postings_with_inventory(trade, state)
                            .map_err(|e| e.at_row("inventory", line))?;
                        unmatched.extend(std::iter::repeat_n(
                            line,
                            std::mem::take(&mut state.unmatched),
                        ));
                    }
                    if !split {
                        annotate_trade_profit_metadata(trade).map_err(|e| e.at_row("pnl", line))?;
                    }
                }
                ledger
                    .push(&tx, key)
                    .map_err(|e| ImporterError::Io(e).at_row("render", line))?;
            }
            Ok(None) => ignored += 1,
            Err(error) => {
                let error = error.at_row("transform", line);
                if loaded.reader.strict_mode {
                    return Err(error);
                }
                failed += 1;
                warn!("provider={} {error}", provider.name());
            }
        }
        Ok(())
    };
    if loaded.mapping.symbol.is_some() {
        let mut rows = TradeRows::default();
        read(&mut |row| {
            rows.push(row);
            Ok(())
        })?;
        for (row, positions) in rows.ordered() {
            transform(row, positions)?;
        }
    } else {
        read(&mut |row| transform(row, false))?;
    }
    info!(
        "stage=transform provider={} imported={} ignored={ignored} failed={failed}",
        provider.name(),
        ledger.count
    );
    if ledger.count == 0 {
        return Err(ImporterError::Conversion(format!(
            "stage=transform no transactions to write, ignored={ignored} failed={failed}, check ignore rules and mapping"
        )));
    }
    info!(
        "stage=inventory provider={} unmatched_postings={}",
        provider.name(),
        unmatched.len()
    );
    // Report the affected posting, without logging dates, symbols or quantities.
    for line in unmatched {
        warn!(
            "stage=inventory provider={} line={line} unmatched=1 reason=insufficient_inventory check inventory_seed_files",
            provider.name()
        );
    }
    if let Some(state) = inventory {
        for (seed, line) in state.unmatched_seeds {
            warn!(
                "stage=inventory provider={} seed_index={seed} line={line} unmatched=1 reason=insufficient_history check prior holdings",
                provider.name()
            );
        }
    }
    Ok(ledger)
}

#[cfg(test)]
mod tests {
    use crate::model::transaction::Transaction;
    use chrono::NaiveDate;

    use crate::{
        error::{ImporterError, ImporterResult},
        interface::provider::Provider,
        model::{
            config::provider::ProviderConfig, data::raw_record::RawRecord,
            rule::rule_engine::RuleEngine,
        },
        providers::banks::ccb::CcbProvider,
    };

    use super::{Ledger, LoadedConfig};

    fn run(provider: &dyn Provider, rows: Vec<RawRecord>, strict: bool) -> ImporterResult<Ledger> {
        let provider_config = ProviderConfig::default();
        let mapping = Default::default();
        let loaded = LoadedConfig {
            reader: crate::runtime::reader::tabular::TabularRecordReader::prepare(
                &provider_config,
                strict,
                &mapping,
                None,
            )?,
            global: Default::default(),
            provider: provider_config,
            output: Default::default(),
            mapping,
            seeds: Default::default(),
            files: Default::default(),
        };
        super::transform_records(provider, &loaded, |emit| {
            rows.into_iter().try_for_each(emit)
        })
    }

    /// 测试桩：按参数选择固定的转换失败或固定的成功交易。
    struct StubProvider(bool);

    impl Provider for StubProvider {
        fn name(&self) -> &'static str {
            "stub"
        }

        fn transform(
            &self,
            _record: RawRecord,
            _rule_engine: &RuleEngine,
            _config: &ProviderConfig,
        ) -> ImporterResult<Option<Transaction>> {
            if !self.0 {
                return Err(ImporterError::Conversion("mock failure".to_string()));
            }
            Ok(Some(Transaction::new(
                NaiveDate::from_ymd_opt(2025, 1, 1).expect("valid date"),
                "ok",
            )))
        }
    }

    #[test]
    fn strict_mode_returns_error_on_transform_failure() {
        let provider = StubProvider(false);
        let records = vec![RawRecord::new()];

        let result = run(&provider, records, true);
        assert!(result.is_err());
    }

    #[test]
    fn non_strict_mode_rejects_total_failure() {
        let provider = StubProvider(false);
        let records = vec![RawRecord::new()];

        assert!(run(&provider, records, false).is_err());
    }

    #[test]
    fn transform_pipeline_keeps_successful_records() {
        let provider = StubProvider(true);
        let records = vec![RawRecord::new(), RawRecord::new()];

        let result = run(&provider, records, true).expect("transform should succeed");

        assert_eq!(result.count, 2);
    }

    #[test]
    fn multi_column_missing_date_row_keeps_strict_and_non_strict_transform_semantics() {
        // 使用实际现金流转换逻辑，保留缺日期记录的 strict/non-strict 语义。
        let provider = CcbProvider;

        let mut valid = RawRecord::new();
        valid.date = NaiveDate::from_ymd_opt(2026, 3, 1);
        valid.amount = Some(rust_decimal::Decimal::new(520, 0));
        valid.transaction_type = Some("支出".to_string());

        let mut missing_date = RawRecord::new();
        missing_date
            .extra
            .insert("note".to_string(), "中段说明".to_string());
        missing_date
            .extra
            .insert("channel".to_string(), "手机银行".to_string());
        missing_date.source_line = 8;

        let strict_error = run(&provider, vec![valid.clone(), missing_date.clone()], true)
            .err()
            .expect("strict mode must still reject a multi-column row without a date");
        assert!(strict_error.to_string().contains("Missing date"));

        let non_strict_transactions = run(&provider, vec![valid, missing_date], false)
            .expect("non-strict mode should warn and retain the valid transaction");
        assert_eq!(non_strict_transactions.count, 1);
    }
}
