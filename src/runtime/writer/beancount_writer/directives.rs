//! `open` / `commodity` 指令写出逻辑。
//!
//! 本模块为 [`super::BeancountWriter`] 提供账户与商品声明相关能力：
//! - 解析 `open` / `commodity` 指令日期；
//! - 汇总账户法币与非法币持仓特征；
//! - 规范化 `booking_method`；
//! - 收集需要声明的商品代码。
//!
//! # 示例
//! ```rust
//! use beancount_importer_rust::model::{
//!     account::{amount::Amount, cost::Cost, posting::Posting},
//!     config::output::OutputConfig,
//!     transaction::Transaction,
//! };
//! use beancount_importer_rust::runtime::writer::beancount_writer::BeancountWriter;
//! use chrono::NaiveDate;
//! use rust_decimal_macros::dec;
//!
//! let tx = Transaction::new(
//!     NaiveDate::from_ymd_opt(2024, 5, 1).expect("valid date"),
//!     "Buy fund",
//! )
//! .with_posting(
//!     Posting::new("Assets:Broker:Securities")
//!         .with_amount(Amount::new(dec!(10), "SEC_123456"))
//!         .with_cost(Cost::new(dec!(1.23), "CNY")),
//! )
//! .with_posting(Posting::new("Assets:Broker:Cash").with_amount(Amount::new(dec!(-12.3), "CNY")));
//!
//! let writer = BeancountWriter::new(OutputConfig {
//!     emit_open_directives: true,
//!     open_date: Some("2024-01-01".to_string()),
//!     ..OutputConfig::default()
//! });
//!
//! let mut output = Vec::new();
//! writer.write(&[tx], &mut output).expect("write should succeed");
//!
//! let rendered = String::from_utf8(output).expect("valid utf8");
//! assert!(rendered.contains("2024-01-01 open Assets:Broker:Cash CNY"));
//! assert!(rendered.contains("2024-01-01 commodity SEC_123456"));
//! ```

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;

use crate::{model::transaction::Transaction, utils::currency_kind::is_fiat_currency};

use super::{BeancountWriter, OpenAccountInfo};

#[derive(Default)]
pub(super) struct Directives {
    earliest: Option<NaiveDate>,
    accounts: BTreeMap<String, OpenAccountInfo>,
    symbols: BTreeSet<String>,
}

impl Directives {
    /// One pass over postings. Account and commodity order must be stable.
    pub(super) fn collect(&mut self, writer: &BeancountWriter, tx: &Transaction) {
        self.earliest = Some(self.earliest.map_or(tx.date, |date| date.min(tx.date)));
        for posting in &tx.postings {
            let account = writer.config.emit_open_directives.then(|| {
                self.accounts
                    .entry(writer.config.render_account(&posting.account).into_owned())
                    .or_default()
            });
            let Some(amount) = &posting.amount else {
                continue;
            };
            let priced = posting.cost.is_some() || posting.price.is_some();
            if account.is_none() && !priced {
                continue;
            }
            let fiat = is_fiat_currency(&amount.currency);
            if let Some(info) = account {
                if fiat {
                    if !info.fiat_currencies.contains(&amount.currency) {
                        info.fiat_currencies.insert(amount.currency.clone());
                    }
                } else {
                    info.has_non_fiat = true;
                }
            }
            if !fiat && priced && !self.symbols.contains(&amount.currency) {
                self.symbols.insert(amount.currency.clone());
            }
        }
    }

    pub(super) fn write(
        self,
        writer: &BeancountWriter,
        out: &mut dyn std::io::Write,
    ) -> std::io::Result<()> {
        let Self {
            earliest,
            accounts,
            symbols,
        } = self;
        let Some(date) = writer
            .config
            .open_date
            .as_deref()
            .and_then(|s| NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok())
            .or(earliest)
        else {
            return Ok(());
        };
        if !accounts.is_empty() {
            let booking = writer
                .config
                .booking_method
                .as_deref()
                .map(str::to_ascii_uppercase);
            for (account, info) in accounts {
                write!(out, "{date} open {account}")?;
                if info.has_non_fiat {
                    if let Some(method) = &booking {
                        write!(out, " \"{method}\"")?;
                    }
                } else {
                    for (i, currency) in info.fiat_currencies.into_iter().enumerate() {
                        let sep = if i == 0 { " " } else { ", " };
                        write!(out, "{sep}{currency}")?;
                    }
                }
                writeln!(out)?;
            }
            writeln!(out)?;
        }
        if !symbols.is_empty() {
            for symbol in symbols {
                writeln!(out, "{date} commodity {symbol}")?;
            }
            writeln!(out)?;
        }
        Ok(())
    }
}
