//! 交易与过账渲染逻辑。
//!
//! 本模块负责把 `Transaction` 与 `Posting` 渲染为 Beancount 文本行，
//! 并处理以下细节：
//! - 标题行中的 `payee` / `narration` / tags / links；
//! - 过账行中的金额、成本与价格格式；
//! - metadata 键名规范化与稳定排序输出；
//! - 同一笔内保留标签、链接和过账的原顺序。交易元数据缩进两格，过账元数据缩进四格。
//! - 日期格式与字符串转义。
//!
//! # 示例
//! ```rust
//! use beancount_importer_rust::model::{
//!     account::{amount::Amount, posting::Posting},
//!     config::output::OutputConfig,
//!     transaction::Transaction,
//! };
//! use beancount_importer_rust::runtime::writer::beancount_writer::BeancountWriter;
//! use chrono::NaiveDate;
//! use rust_decimal_macros::dec;
//!
//! let tx = Transaction::new(
//!     NaiveDate::from_ymd_opt(2024, 6, 1).expect("valid date"),
//!     "Tagged transaction",
//! )
//! .with_payee("Payee")
//! .with_tag("food")
//! .with_link("order123")
//! .with_posting(Posting::new("Expenses:Food").with_amount(Amount::new(dec!(10), "CNY")))
//! .with_posting(Posting::new("Assets:Cash").with_amount(Amount::new(dec!(-10), "CNY")));
//!
//! let writer = BeancountWriter::new(OutputConfig::default());
//! let mut output = Vec::new();
//! writer.write(&[tx], &mut output).expect("write should succeed");
//!
//! let rendered = String::from_utf8(output).expect("valid utf8");
//! assert!(rendered.contains("\"Payee\" \"Tagged transaction\" #food ^order123"));
//! assert!(rendered.contains("Expenses:Food  10.00 CNY"));
//! ```

use std::{collections::HashMap, io::Write};

use log::trace;

use crate::{
    model::{
        account::posting::Posting,
        config::meta_value::{Escaped, MetaValue},
        transaction::Transaction,
    },
    utils::metadata::ensure_beancount_metadata_key,
};

use super::BeancountWriter;

impl BeancountWriter {
    /// 写出单笔交易。
    ///
    /// # 参数
    /// - `tx`：待写出的交易；
    /// - `writer`：目标写出流。
    ///
    /// # 返回值
    /// - `Ok(())`：写出成功；
    /// - `Err(std::io::Error)`：底层写入失败。
    pub(super) fn write_transaction(
        &self,
        tx: &Transaction,
        writer: &mut Vec<u8>,
    ) -> std::io::Result<()> {
        trace!(
            "stage=render date={} postings={}",
            tx.date,
            tx.postings.len()
        );

        let date_format = Self::sanitize_date_format(&self.config.date_format);
        if date_format == "%Y-%m-%d" {
            write!(writer, "{} {}", tx.date, tx.flag)?;
        } else {
            write!(writer, "{} {}", tx.date.format(date_format), tx.flag)?;
        }

        // 对手方可以省略，摘要始终有一对引号。转义由同一套文本格式化逻辑完成。
        if let Some(payee) = &tx.payee {
            write!(writer, " \"{}\"", Escaped(payee))?;
        }
        write!(writer, " \"{}\"", Escaped(&tx.narration))?;
        for (prefix, items) in [('#', &tx.tags), ('^', &tx.links)] {
            for item in items.iter().map(|v| v.trim()).filter(|v| !v.is_empty()) {
                write!(writer, " {prefix}{item}")?;
            }
        }
        writer.push(b'\n');
        Self::write_sorted_metadata(&tx.metadata, "  ", writer)?;

        for posting in &tx.postings {
            self.write_posting(posting, writer)?;
        }

        Ok(())
    }

    /// 写出一条过账分录。
    ///
    /// 该函数会依次写出：账户、金额、成本（含推断成本）与价格，
    /// 然后输出该过账关联的 metadata。
    fn write_posting(&self, posting: &Posting, writer: &mut Vec<u8>) -> std::io::Result<()> {
        let account = self.config.render_account(&posting.account);

        writer.extend_from_slice(b"  ");
        if let Some(flag) = posting.flag {
            write!(writer, "{flag} ")?;
        }
        writer.extend_from_slice(account.as_bytes());

        if let Some(amount) = &posting.amount {
            let value = amount.number;
            // 配置的是最少小数位。比如设置两位时 3 写成 3.00，0.00005 份仍要完整保留。
            // 超出位数时只允许省略没有数值意义的尾零。
            let prec = if value.scale() <= self.config.decimal_places {
                self.config.decimal_places
            } else {
                self.config.decimal_places.max(value.normalize().scale())
            } as usize;
            write!(writer, "  {value:.prec$} {}", amount.currency)?;
        }

        // `{}` 与 `{<cost>}` 互斥：推断成本优先于显式成本。
        if posting.inferred_cost {
            write!(writer, " {{}}")?;
        } else if let Some(cost) = &posting.cost {
            write!(writer, " {{{}}}", cost)?;
        }

        if let Some(price) = &posting.price {
            write!(writer, " @ {}", price)?;
        }

        writer.push(b'\n');
        Self::write_sorted_metadata(&posting.metadata, "    ", writer)
    }

    /// 按键名排序写出 metadata，保证输出稳定。
    fn write_sorted_metadata(
        metadata: &HashMap<String, MetaValue>,
        indent: &str,
        writer: &mut Vec<u8>,
    ) -> std::io::Result<()> {
        if metadata.is_empty() {
            return Ok(());
        }
        // 排序只移动对键值的引用，不复制长备注。比较使用保存的原键，输出前才做最后的格式检查。
        let mut entries: Vec<_> = metadata.iter().collect();
        entries.sort_unstable_by_key(|(key, _)| *key);

        for (key, value) in entries {
            // Beancount metadata key 必须满足标识符规则。
            let normalized;
            let key = if key.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                && key.bytes().all(|b| b.is_ascii_alphanumeric())
            {
                key
            } else {
                normalized = ensure_beancount_metadata_key(key);
                &normalized
            };
            writeln!(writer, "{indent}{key}: {value}")?;
        }

        Ok(())
    }

    /// 去掉日期格式两端多余的空白及成对引号，兼容把引号也写进配置值的旧写法。
    fn sanitize_date_format(raw: &str) -> &str {
        let trimmed = raw.trim();
        match trimmed.as_bytes() {
            [b'"', .., b'"'] | [b'\'', .., b'\''] => &trimmed[1..trimmed.len() - 1],
            _ => trimmed,
        }
    }
}
