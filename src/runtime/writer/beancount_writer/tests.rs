//! 检查文件头、正文和过账的实际字节。大文件用同一批交易分别走直接写出和暂存回读，
//! 用前者核对分块、同键排序和尾部处理。故障用例覆盖截断、断连以及刷新失败。
//! 关键符号：test_simple_transaction、test_quoted_date_format_is_sanitized、test_inferred_cost_posting_is_rendered_as_empty_braces、test_open_directives_are_emitted_when_enabled。

use chrono::NaiveDate;
use rust_decimal_macros::dec;

use super::*;
use crate::model::account::{amount::Amount, cost::Cost, posting::Posting, price::Price};

/// 检查最小交易的标题和过账格式。
#[test]
fn test_simple_transaction() {
    let tx = Transaction::new(
        NaiveDate::from_ymd_opt(2024, 1, 15).expect("valid date"),
        "Coffee at Starbucks",
    )
    .with_payee("Starbucks")
    .with_posting(Posting::new("Expenses:Food:Coffee").with_amount(Amount::new(dec!(35.00), "CNY")))
    .with_posting(Posting::new("Assets:Cash"));

    let writer = BeancountWriter::new(OutputConfig::default());
    let mut output = Vec::new();
    {
        let mut cursor = std::io::Cursor::new(&mut output);
        writer
            .write(&[tx], &mut cursor)
            .expect("writer should succeed");
    }

    let result = String::from_utf8(output).expect("utf8 output");
    assert!(result.contains("2024-01-15 * \"Starbucks\" \"Coffee at Starbucks\""));
    assert!(result.contains("Expenses:Food:Coffee  35.00 CNY"));
    assert!(result.contains("Assets:Cash"));
}

/// 兼容日期模板值中额外的成对引号。
#[test]
fn test_quoted_date_format_is_sanitized() {
    let tx = Transaction::new(
        NaiveDate::from_ymd_opt(2024, 3, 1).expect("valid date"),
        "Quoted date format",
    )
    .with_posting(Posting::new("Assets:Cash"));

    let config = OutputConfig {
        date_format: "\"%Y-%m-%d\"".to_string(),
        ..OutputConfig::default()
    };
    let writer = BeancountWriter::new(config);

    let mut output = Vec::new();
    {
        let mut cursor = std::io::Cursor::new(&mut output);
        writer
            .write(&[tx], &mut cursor)
            .expect("writer should succeed");
    }

    let result = String::from_utf8(output).expect("utf8 output");
    assert!(result.starts_with("2024-03-01 *"));
    assert!(!result.starts_with("\"2024-03-01\" *"));
}

/// 待匹配成本必须写成空花括号，回放才能区分普通现金。
#[test]
fn test_inferred_cost_posting_is_rendered_as_empty_braces() {
    let tx = Transaction::new(
        NaiveDate::from_ymd_opt(2024, 3, 2).expect("valid date"),
        "Sell security",
    )
    .with_posting(
        Posting::new("Assets:Broker:Securities")
            .with_amount(Amount::new(dec!(-10), "SEC_123456"))
            .with_inferred_cost()
            .with_price(Price::new(dec!(1.23), "CNY")),
    )
    .with_posting(Posting::new("Assets:Broker:Cash").with_amount(Amount::new(dec!(12.30), "CNY")))
    .with_posting(Posting::new("Income:Investing:Capital-Gains"));

    let writer = BeancountWriter::new(OutputConfig::default());
    let mut output = Vec::new();
    {
        let mut cursor = std::io::Cursor::new(&mut output);
        writer
            .write(&[tx], &mut cursor)
            .expect("writer should succeed");
    }

    let result = String::from_utf8(output).expect("utf8 output");
    assert!(result.contains("-10.00 SEC_123456 {} @ 1.23 CNY"));
}

/// 开启开户指令时应列出使用到的账户。
#[test]
fn test_open_directives_are_emitted_when_enabled() {
    let tx = Transaction::new(
        NaiveDate::from_ymd_opt(2024, 5, 1).expect("valid date"),
        "Buy fund",
    )
    .with_posting(
        Posting::new("Assets:Broker:Securities")
            .with_amount(Amount::new(dec!(10), "SEC_123456"))
            .with_cost(Cost::new(dec!(1.23), "CNY")),
    )
    .with_posting(Posting::new("Assets:Broker:Cash").with_amount(Amount::new(dec!(-12.30), "CNY")))
    .with_posting(
        Posting::new("Expenses:Investing:Fees").with_amount(Amount::new(dec!(0.10), "CNY")),
    );

    let config = OutputConfig {
        emit_open_directives: true,
        open_date: Some("2024-01-01".to_string()),
        ..OutputConfig::default()
    };
    let writer = BeancountWriter::new(config);

    let mut output = Vec::new();
    {
        let mut cursor = std::io::Cursor::new(&mut output);
        writer
            .write(&[tx], &mut cursor)
            .expect("writer should succeed");
    }

    let result = String::from_utf8(output).expect("utf8 output");
    assert!(result.contains("2024-01-01 open Assets:Broker:Cash CNY"));
    assert!(result.contains("2024-01-01 open Assets:Broker:Securities"));
    assert!(result.contains("2024-01-01 open Expenses:Investing:Fees CNY"));
}

/// 持仓账户的开户指令需要附上配置的匹配方式。
#[test]
fn test_open_directives_include_booking_method_for_non_fiat_accounts() {
    let tx = Transaction::new(
        NaiveDate::from_ymd_opt(2024, 5, 1).expect("valid date"),
        "Buy fund",
    )
    .with_posting(
        Posting::new("Assets:Broker:Securities")
            .with_amount(Amount::new(dec!(10), "SEC_123456"))
            .with_cost(Cost::new(dec!(1.23), "CNY")),
    )
    .with_posting(Posting::new("Assets:Broker:Cash").with_amount(Amount::new(dec!(-12.30), "CNY")));

    let config = OutputConfig {
        emit_open_directives: true,
        open_date: Some("2024-01-01".to_string()),
        booking_method: Some("fifo".to_string()),
        ..OutputConfig::default()
    };
    let writer = BeancountWriter::new(config);

    let mut output = Vec::new();
    {
        let mut cursor = std::io::Cursor::new(&mut output);
        writer
            .write(&[tx], &mut cursor)
            .expect("writer should succeed");
    }

    let result = String::from_utf8(output).expect("utf8 output");
    assert!(result.contains("2024-01-01 open Assets:Broker:Securities \"FIFO\""));
    assert!(result.contains("2024-01-01 open Assets:Broker:Cash CNY"));
}

/// 商品指令要有日期且使用小写关键字。
#[test]
fn test_commodity_directive_uses_date_and_lowercase_keyword() {
    let tx = Transaction::new(
        NaiveDate::from_ymd_opt(2024, 5, 1).expect("valid date"),
        "Buy fund",
    )
    .with_posting(
        Posting::new("Assets:Broker:Securities")
            .with_amount(Amount::new(dec!(10), "SEC_123456"))
            .with_cost(Cost::new(dec!(1.23), "CNY")),
    )
    .with_posting(Posting::new("Assets:Broker:Cash").with_amount(Amount::new(dec!(-12.30), "CNY")));

    let writer = BeancountWriter::new(OutputConfig::default());
    let mut output = Vec::new();
    {
        let mut cursor = std::io::Cursor::new(&mut output);
        writer
            .write(&[tx], &mut cursor)
            .expect("writer should succeed");
    }

    let result = String::from_utf8(output).expect("utf8 output");
    assert!(result.contains("2024-05-01 commodity SEC_123456"));
    assert!(!result.contains("COMMODITY"));
}

/// 标签和链接紧跟交易标题。
#[test]
fn test_tags_and_links_are_emitted_on_header_line() {
    let tx = Transaction::new(
        NaiveDate::from_ymd_opt(2024, 6, 1).expect("valid date"),
        "Tagged transaction",
    )
    .with_payee("Payee")
    .with_tag("food")
    .with_tag("lunch")
    .with_link("order123")
    .with_posting(Posting::new("Expenses:Food").with_amount(Amount::new(dec!(10), "CNY")))
    .with_posting(Posting::new("Assets:Cash").with_amount(Amount::new(dec!(-10), "CNY")));

    let writer = BeancountWriter::new(OutputConfig::default());
    let mut output = Vec::new();
    {
        let mut cursor = std::io::Cursor::new(&mut output);
        writer
            .write(&[tx], &mut cursor)
            .expect("writer should succeed");
    }

    let result = String::from_utf8(output).expect("utf8 output");
    assert!(result.contains("\"Payee\" \"Tagged transaction\" #food #lunch ^order123"));
    assert!(!result.contains("; Tags:"));
    assert!(!result.contains("; Links:"));
}

/// 以稳定排序后的库输出作参照，核对转存和随机回读的所有字节。
#[test]
fn spilled_cash_runs_match_stably_sorted_library_output() {
    use crate::model::config::meta_value::MetaValue;
    let config = OutputConfig {
        emit_open_directives: true,
        ..Default::default()
    };
    let mut ledger = Ledger::new(config.clone());
    ledger.spill = Some(scratch_file().unwrap());
    let mut rows = Vec::new();
    for (i, day) in [3, 2, 2, 2, 1, 2, 3, 1].into_iter().enumerate() {
        let date = NaiveDate::from_ymd_opt(2026, 1, day).unwrap();
        let text = if i == 0 { BLOCK + 1 } else { BLOCK / 3 };
        let tx = Transaction::new(date, format!("{i}-{}\"\\\n尾", "字".repeat(text)))
            .with_meta("note", MetaValue::String("多\r\n行\"\\\0".into()))
            .with_posting(Posting::new(format!("Assets:A{i}")));
        ledger
            .push(&tx, Some((date, true, None, true, None)))
            .unwrap();
        rows.push(tx);
    }
    assert!(ledger.spill.is_some());
    let mut actual = Vec::new();
    ledger.write(&mut actual).unwrap();
    rows.sort_by_key(|tx| tx.date);
    let mut expected = Vec::new();
    BeancountWriter::new(config)
        .write(&rows, &mut expected)
        .unwrap();
    assert_eq!(actual.len(), expected.len());
    assert!(actual == expected);
    let text = String::from_utf8(actual).unwrap();
    assert!(text.contains("多\\r\\n行\\\"\\\\\0"));
    assert!(text.starts_with("2026-01-01 open Assets:A0"));
}

/// 有序转存也要保留同键次序和不足一块的尾部。
#[test]
fn sequential_spill_preserves_ties_and_small_final_block() {
    let mut ledger = Ledger::new(Default::default());
    let day = NaiveDate::from_ymd_opt(2026, 2, 1).unwrap();
    let tx = Transaction::new(day, "a".repeat(8192));
    let mut rows = vec![tx; 140];
    rows.push(Transaction::new(day, "tail"));
    for tx in &rows {
        ledger
            .push(tx, Some((day, true, None, true, None)))
            .unwrap();
    }
    assert!(ledger.spill.is_some() && !ledger.block.is_empty());
    let mut result = Vec::new();
    ledger.write(&mut result).unwrap();
    let mut expected = Vec::new();
    BeancountWriter::new(Default::default())
        .write(&rows, &mut expected)
        .unwrap();
    assert!(result == expected);
}

/// 人为截断暂存文件，顺序复制和随机回读都要报告失败。
#[test]
fn truncated_spool_is_an_error_in_both_replay_orders() {
    for days in [[1, 2], [2, 1]] {
        let mut ledger = Ledger::new(Default::default());
        ledger.spill = Some(scratch_file().unwrap());
        for n in days {
            let day = NaiveDate::from_ymd_opt(2026, 2, n).unwrap();
            let tx = Transaction::new(day, "x".repeat(BLOCK));
            ledger
                .push(&tx, Some((day, true, None, true, None)))
                .unwrap();
        }
        ledger
            .spill
            .as_ref()
            .unwrap()
            .set_len(ledger.offset - 1)
            .unwrap();
        let err = ledger.write(&mut io::sink()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    }
}

/// 回读过程中断连或刷新失败都要传回，不能重放整块。
#[test]
fn spilled_replay_propagates_disconnect_and_flush_failure_without_retry() {
    struct Sink {
        limit: usize,
        sent: usize,
        failed: bool,
    }
    impl Write for Sink {
        /// 模拟接收部分数据后失败的目标。
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            assert!(!self.failed, "retried after disconnect");
            if self.sent == self.limit {
                self.failed = true;
                return Err(io::ErrorKind::ConnectionReset.into());
            }
            let n = (self.limit - self.sent).min(bytes.len()).min(997);
            self.sent += n;
            Ok(n)
        }
        /// 把刷新故障与正文写入故障分开触发。
        fn flush(&mut self) -> io::Result<()> {
            Err(io::ErrorKind::TimedOut.into())
        }
    }
    for days in [[1, 2], [2, 1]] {
        for (limit, kind) in [
            (BLOCK + 1, io::ErrorKind::ConnectionReset),
            (usize::MAX, io::ErrorKind::TimedOut),
        ] {
            let mut ledger = Ledger::new(Default::default());
            ledger.spill = Some(scratch_file().unwrap());
            for n in days {
                let day = NaiveDate::from_ymd_opt(2026, 2, n).unwrap();
                let tx = Transaction::new(day, "x".repeat(BLOCK));
                ledger
                    .push(&tx, Some((day, true, None, true, None)))
                    .unwrap();
            }
            let expected = ledger.offset as usize;
            let mut out = Sink {
                limit,
                sent: 0,
                failed: false,
            };
            assert_eq!(ledger.write(&mut out).unwrap_err().kind(), kind);
            assert_eq!(out.sent, limit.min(expected));
        }
    }
}

/// Unix 临时文件在写入前就应只对本用户开放且没有目录项。
#[cfg(unix)]
#[test]
fn scratch_is_private_and_unlinked_before_use() {
    use std::os::unix::fs::MetadataExt;
    let mut file = scratch_file().unwrap();
    let metadata = file.metadata().unwrap();
    assert_eq!(metadata.nlink(), 0);
    assert_eq!(metadata.mode() & 0o077, 0);
    file.write_all(b"private").unwrap();
    file.rewind().unwrap();
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"private");
}

/// 正文已按序转存后才遇到更早交易，回读也应能先取内存尾段。
#[test]
fn late_disorder_after_sequential_spill_replays_the_pending_tail_first() {
    let mut ledger = Ledger::new(Default::default());
    for (day, text) in [
        (2, "x".repeat(SEQUENTIAL_LIMIT as usize)),
        (1, "first".into()),
    ] {
        let date = NaiveDate::from_ymd_opt(2026, 1, day).unwrap();
        ledger
            .push(
                &Transaction::new(date, text),
                Some((date, true, None, true, None)),
            )
            .unwrap();
    }
    assert!(ledger.spill.is_some() && !ledger.block.is_empty());
    let mut output = Vec::new();
    ledger.write(&mut output).unwrap();
    assert!(output.starts_with(b"2026-01-01 * \"first\"\n\n2026-01-02 * \"xxx"));
    assert_eq!(
        output.iter().filter(|&&b| b == b'x').count(),
        SEQUENTIAL_LIMIT as usize
    );
}
