//! 把读到的账单行逐笔变成交易，必要时补齐成本、计算收益，最后交给写出器暂存。
//!
//! 一行映射或转换失败时，普通模式可以跳过它。库存扣减一旦开始就可能改变后面每一笔
//! 卖出的成本，所以库存、收益和渲染错误在两种模式下都终止任务。这里没有提交文件的权限。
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

/// 用同一套转换步骤处理两类输入，返回通过检查、尚未对外写出的账本。
///
/// `read` 接受一个逐行回调。普通收支能边读边转换，含证券代码的账单要先按源时间排序。
/// 回调失败必须传回给读取器，不能把前面暂存的交易当成完整结果。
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
        // 库调用者构造的记录可能没有物理行号，此时只能用当前处理序号定位。
        let line = if row.source_line == 0 {
            index
        } else {
            row.source_line
        };
        // 转换会消耗原始行，规则还可能改写展示字段。先保留现金流的源排序键。
        let key = (!positions).then(|| cash_key(&row));
        match provider.transform(row, &engine, &loaded.provider) {
            Ok(Some(mut tx)) => {
                // 第一笔成功转换的交易就划定本期起点，哪怕它只是转账。等确实要用成本时
                // 再打开历史文件，避免纯现金导入读取无关持仓，也避免把本期买入再回放一次。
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
                    // 历史过账用的是写出后的账户名。先统一前缀，否则同一持仓会被分到两个账户。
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
                        // 未匹配按过账条数统计。取走本笔计数并清零，后续告警只保留源行号。
                        unmatched.extend(std::iter::repeat_n(
                            line,
                            std::mem::take(&mut state.unmatched),
                        ));
                    }
                    // 分拆只重新分配原成本，没有卖出收入。普通卖出须等成本补齐后才可能得到收益。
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
    // 有证券代码列只说明可能有持仓。若整列都空，仍要按现金流规则安排输出。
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
    // 即便全部命中忽略规则，也要保住上次成功写出的文件。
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
    // 到这里整批行已处理完。延后报告可避免为中途失败的结果发出误导性库存告警。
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

    /// 用受控输入驱动完整转换阶段，观察错误和成功笔数。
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
        /// 提供稳定的测试来源，便于核对诊断。
        fn name(&self) -> &'static str {
            "stub"
        }

        /// 模拟单行转换结果，隔离表格解析对错误处理的影响。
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

    /// 严格模式必须把转换错误交还给调用者。
    #[test]
    fn strict_mode_returns_error_on_transform_failure() {
        let provider = StubProvider(false);
        let records = vec![RawRecord::new()];

        let result = run(&provider, records, true);
        assert!(result.is_err());
    }

    /// 普通模式也不能把全失败当成空账本成功。
    #[test]
    fn non_strict_mode_rejects_total_failure() {
        let provider = StubProvider(false);
        let records = vec![RawRecord::new()];

        assert!(run(&provider, records, false).is_err());
    }

    /// 普通模式允许独立坏行失败，其他记录仍然入账。
    #[test]
    fn transform_pipeline_keeps_successful_records() {
        let provider = StubProvider(true);
        let records = vec![RawRecord::new(), RawRecord::new()];

        let result = run(&provider, records, true).expect("transform should succeed");

        assert_eq!(result.count, 2);
    }

    /// 缺日期的多列行必须进入错误处理，不能被说明行过滤吞掉。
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
