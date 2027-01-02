//! 用规则执行前的原始字段决定顺序。证券排序影响谁先消耗持仓，现金流排序只影响展示。
//!
//! 证券行先保存在连续缓冲中，排序时只移动日期、行序号和指向字段的索引。
//! 这样即使最后一行才出现手续费，也不用给前面每一行分配一个空的十进制数。
use crate::model::{
    data::raw_record::{CashflowDirection, RawRecord},
    transaction::SplitTerms,
};
use chrono::{NaiveDate, NaiveTime};
use rust_decimal::Decimal;
use std::ops::Range;

/// 一行的排序信息和取数位置。委托日缺失时只在比较时借用交易日，还原时仍是空值。
struct TradeKey {
    day: Option<NaiveDate>,
    placed: Option<NaiveDate>,
    time: Option<NaiveTime>,
    index: usize,
    line: usize,
    /// 这一行占用的文本字段下标范围，末尾按键、值交替保存扩展字段。
    text: Range<usize>,
    /// 数值起点。数值个数由存在位图决定，因此无需再保存结束下标。
    numbers: usize,
    text_mask: u8,
    number_mask: u8,
    direction: Option<CashflowDirection>,
    split: Option<Box<SplitTerms>>,
}

/// 将文本和数值分开存放。每组用一个字节标记哪些列有值，显式零和空字符串都占位置。
/// 新增标准列要同时考虑这里的容量和下方的列清单，否则排序后恢复的记录可能丢字段。
#[derive(Default)]
pub(super) struct TradeRows {
    order: Vec<TradeKey>,
    text: csv::StringRecord,
    numbers: Vec<Decimal>,
    positions: bool,
}

/// 按列顺序只存有值的单元格，最低位对应第一列。超过八列时让编译直接失败。
fn pack<T, const N: usize>(cells: [Option<T>; N], mut store: impl FnMut(T)) -> u8 {
    const { assert!(N <= u8::BITS as usize) };
    let mut mask = 0;
    for (i, cell) in cells.into_iter().enumerate() {
        if let Some(value) = cell {
            mask |= 1 << i;
            store(value);
        }
    }
    mask
}

/// 无论是否有值都消耗一个标记位。只有置位时才推进数据游标，避免后续列错位。
fn unpack<T>(mask: &mut u8, next: impl FnOnce() -> T) -> Option<T> {
    let present = *mask & 1 != 0;
    *mask >>= 1;
    present.then(next)
}

/// 用同一份列清单生成存入和还原代码。调整顺序时两端必须同步。
macro_rules! trade_columns {
    (text: $($text:ident),+; numbers: $($number:ident),+) => {
        impl TradeRows {
            /// 记住写入前的起点，再把普通文本和扩展键值连续存入这一行的范围。
            pub fn push(&mut self, row: RawRecord) {
                let start = self.text.len();
                let numbers = self.numbers.len();
                self.positions |= row.symbol.is_some();
                let text_mask = pack([$(row.$text),+], |s| self.text.push_field(&s));
                let number_mask = pack([$(row.$number),+], |n| self.numbers.push(n));
                for (key, value) in row.extra {
                    self.text.push_field(&key);
                    self.text.push_field(&value);
                }
                self.order.push(TradeKey {
                    day: row.date, placed: row.commission_date, time: row.executed_at,
                    index: self.order.len(), line: row.source_line,
                    text: start..self.text.len(), numbers, text_mask, number_mask,
                    direction: row.split_direction, split: row.split,
                });
            }

            /// 消耗整张表，每次恢复一行。返回的布尔值对全表一致，包含没有代码的转账行。
            pub fn ordered(mut self) -> impl Iterator<Item = (RawRecord, bool)> {
                if self.positions {
                    // 最后一级键是唯一的原始行序号。因此即使用不稳定排序，同一时刻也保持输入次序。
                    self.order.sort_unstable_by_key(|k| {
                        (k.day, k.placed.or(k.day).unwrap_or_default(), k.time, k.index)
                    });
                }
                self.order.into_iter().map(move |mut key| {
                    let mut text = key.text;
                    let mut numbers = self.numbers[key.numbers..].iter();
                    let mut string = || self.text[text.next().unwrap()].to_owned();
                    let mut number = || *numbers.next().unwrap();
                    let row = RawRecord {
                        source_line: key.line, date: key.day,
                        commission_date: key.placed, executed_at: key.time,
                        split: key.split, split_direction: key.direction,
                        $($text: unpack(&mut key.text_mask, &mut string),)+
                        $($number: unpack(&mut key.number_mask, &mut number),)+
                        // 读完标准字段后剩下的文本一定成对，每次跨两格取一组扩展键和值。
                        extra: text.step_by(2).map(|j| {
                            (self.text[j].to_owned(), self.text[j + 1].to_owned())
                        }).collect(),
                    };
                    (row, self.positions)
                })
            }
        }
    };
}

trade_columns! {
    text: transaction_type, symbol, security_name, currency, payee, narration, reference, status;
    numbers: amount, quantity, unit_price, fee, tax
}

/// 现金流依次比较交易日、委托日、参考号。两个布尔值让缺失项排在有值项后面。
pub(super) type CashKey = (NaiveDate, bool, Option<NaiveDate>, bool, Option<Box<str>>);

/// 空白参考号按缺失处理。完全相同的键由写出器按原始字节偏移保序。
pub(super) fn cash_key(row: &RawRecord) -> CashKey {
    let date = row.commission_date;
    let order = row
        .reference
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(Box::from);
    (
        row.date.unwrap_or_default(),
        date.is_none(),
        date,
        order.is_none(),
        order,
    )
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;

    use super::{RawRecord, cash_key};

    /// 先比较交易日，再比较委托日，避免混排不同交易日。
    #[test]
    fn sorts_by_trade_date_then_commission_date_ascending() {
        let day = |n| NaiveDate::from_ymd_opt(2026, 1, n);
        let row = |date, commission_date, id: &str| RawRecord {
            date: day(date),
            commission_date,
            reference: Some(id.into()),
            ..Default::default()
        };
        let mut rows = [
            row(4, None, "003"),
            row(4, day(8), "002"),
            row(3, day(9), "004"),
            row(4, day(7), "001"),
        ];
        rows.sort_by_cached_key(cash_key);
        assert_eq!(
            rows.map(|r| r.reference.unwrap()),
            ["004", "001", "002", "003"]
        );
    }

    /// 证券排序后还原可选列、扩展字段与原物理行号。
    #[test]
    fn sparse_trade_columns_restore_original_values_and_source_lines() {
        use super::{CashflowDirection, SplitTerms, TradeRows};
        use rust_decimal_macros::dec;
        let day = |n| NaiveDate::from_ymd_opt(2026, 3, n);
        let mut rows = TradeRows::default();
        let mut records = Vec::new();
        for i in 0..513 {
            let mut row = RawRecord {
                source_line: 3 * i + 2,
                date: day(1 + (i % 3) as u32),
                commission_date: (i % 5 == 0).then(|| day(2).unwrap()),
                executed_at: chrono::NaiveTime::from_hms_opt(9, 0, (i % 7) as u32),
                ..Default::default()
            };
            if i % 13 == 0 {
                row.set_extra("note", format!("field-{i}\n,\0"));
                row.set_extra("空", "");
                row.reference = Some(format!("Z-{i}"));
                row.split_direction = Some(CashflowDirection::Income);
            }
            if i == 512 {
                row.symbol = Some("XYZ".into());
                row.quantity = Some(dec!(0.001));
                row.transaction_type = Some("split".into());
                row.split = Some(Box::new(SplitTerms {
                    new_quantity: dec!(3),
                    total_cost: Some(dec!(1)),
                }));
                row.tax = Some(dec!(0));
                row.payee = Some("broker".into());
            }
            rows.push(row.clone());
            records.push(row);
        }
        records.sort_by_key(|r| (r.date, r.commission_date.or(r.date), r.executed_at));
        let mut actual = rows.ordered();
        for expected in records {
            let (row, positions) = actual.next().unwrap();
            assert!(positions);
            assert_eq!(row.source_line, expected.source_line);
            assert_eq!(row.executed_at, expected.executed_at);
            assert_eq!(row.commission_date, expected.commission_date);
            assert_eq!(row.split, expected.split);
            assert_eq!(row.split_direction, expected.split_direction);
            assert_eq!(
                serde_yaml::to_value(row).unwrap(),
                serde_yaml::to_value(expected).unwrap()
            );
        }
        assert!(actual.next().is_none());
    }

    /// 只有末行出现的字段不应占用前面所有行的存储。
    #[test]
    fn sparse_tail_does_not_allocate_empty_cells() {
        use super::TradeRows;
        let mut rows = TradeRows::default();
        for i in 0..10_000 {
            rows.push(RawRecord {
                source_line: i + 1,
                ..Default::default()
            });
        }
        rows.push(RawRecord {
            source_line: 10_001,
            symbol: Some("SYM".into()),
            status: Some(String::new()),
            fee: Some(0.into()),
            ..Default::default()
        });
        assert_eq!(rows.numbers.len(), 1);
        assert_eq!(rows.text.len(), 2);
        for (i, (row, positions)) in rows.ordered().enumerate() {
            assert!(positions);
            assert_eq!(row.source_line, i + 1);
            let tail = i == 10_000;
            assert_eq!(row.symbol.as_deref(), tail.then_some("SYM"));
            assert_eq!(row.status.as_deref(), tail.then_some(""));
            assert_eq!(row.fee, tail.then_some(0.into()));
        }
    }

    /// 遍历不同存在位组合，核对空值还原和无代码时的输入顺序。
    #[test]
    fn every_text_and_decimal_mask_round_trips_in_source_order_without_symbols() {
        use super::TradeRows;
        let mut rows = TradeRows::default();
        for i in 0..4096 {
            let text = |n: usize| (i & (1usize << n) != 0).then(|| format!("{i}-{n}"));
            let number = |n: usize| {
                (i & (1usize << n) != 0).then(|| rust_decimal::Decimal::new(i as i64, n as u32))
            };
            let mut row = RawRecord {
                source_line: i,
                date: NaiveDate::from_ymd_opt(2026, 2, 28 - i as u32 % 28),
                transaction_type: text(0),
                security_name: text(1),
                currency: text(2),
                payee: text(3),
                narration: text(4),
                reference: text(5),
                status: text(6),
                amount: number(7),
                quantity: number(8),
                unit_price: number(9),
                fee: number(10),
                tax: number(11),
                ..Default::default()
            };
            row.set_extra("note", format!("尾{i}"));
            rows.push(row);
        }
        assert_eq!(rows.numbers.len(), 5 * 2048);
        assert_eq!(rows.text.len(), 7 * 2048 + 2 * 4096);
        let mut actual = rows.ordered();
        for i in 0..4096 {
            let (r, positions) = actual.next().unwrap();
            assert!(!positions);
            assert_eq!(r.source_line, i);
            for (n, cell) in [
                r.transaction_type,
                r.security_name,
                r.currency,
                r.payee,
                r.narration,
                r.reference,
                r.status,
            ]
            .into_iter()
            .enumerate()
            {
                assert_eq!(cell, (i & (1 << n) != 0).then(|| format!("{i}-{n}")));
            }
            for (n, cell) in [r.amount, r.quantity, r.unit_price, r.fee, r.tax]
                .into_iter()
                .enumerate()
            {
                assert_eq!(
                    cell.map(|v| (v.mantissa(), v.scale())),
                    (i & (1 << (7 + n)) != 0).then_some((i as i128, 7 + n as u32))
                );
            }
            assert_eq!(r.extra["note"], format!("尾{i}"));
        }
        assert!(actual.next().is_none());
    }
}
