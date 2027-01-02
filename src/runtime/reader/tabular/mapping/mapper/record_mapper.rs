//! 单行字段到 `RawRecord` 的映射。
//!
//! 本模块负责把字段映射配置应用到单条表格行：
//! - 标准字段按映射规则读取；
//! - `extra_fields` 的兼容性映射；
//! - 常见银行导出表头的兜底推断；
//! - `payTime` / `type` 等扩展字段规范化。

use super::Fields;
use crate::{error::ImporterError, utils::decimal::parse_decimal};

use rust_decimal::Decimal;

use crate::{
    error::ImporterResult,
    model::{
        data::raw_record::{CashflowDirection, RawRecord},
        mapping::field_mapping::FieldMapping,
    },
    utils::time::normalize_time_text,
};

use crate::runtime::reader::tabular::TabularRecordReader;

pub(crate) const DATE_FALLBACK_KEYS: [&str; 6] = [
    "交易日期",
    "记账日",
    "入账日期",
    "date",
    "transaction_date",
    "booking_date",
];

impl TabularRecordReader {
    /// 将单行字段映射为 `RawRecord`。
    ///
    /// 当 `mapping` 缺失时，会把所有非空列直接写入 `record.extra`。
    pub(super) fn map_to_raw_record(
        &self,
        fields: &Fields<'_>,
        mapping: Option<&FieldMapping>,
    ) -> ImporterResult<RawRecord> {
        let mut record = RawRecord::new();

        let Some(mapping) = mapping else {
            for (&key, &i) in fields.columns {
                if let Some(value) = fields.cells.get(i).filter(|v| !v.is_empty()) {
                    record.extra.insert(key.to_owned(), value.clone());
                }
            }
            return Ok(record);
        };

        // 标准字段优先按显式映射读取。
        if let Some((date, time)) =
            self.map_date(fields, mapping.date.as_ref(), &mapping.date_formats)?
        {
            record.date = Some(date);
            record.executed_at = time;
        }
        record.amount = fields.decimal(&mapping.amount)?;
        record.currency = fields
            .text(&mapping.currency)
            .or_else(|| fields.first(fields.currencies));
        record.payee = fields
            .text(&mapping.payee)
            .or_else(|| fields.first(fields.payees));
        record.narration = fields.text(&mapping.narration);
        record.transaction_type = fields.text(&mapping.transaction_type);
        record.status = fields.text(&mapping.status);
        record.reference = fields
            .text(&mapping.reference)
            .or_else(|| fields.first(fields.references));
        record.symbol = fields.text(&mapping.symbol);
        record.security_name = fields.text(&mapping.security_name);
        record.quantity = fields.decimal(&mapping.quantity)?;
        record.unit_price = fields.decimal(&mapping.unit_price)?;
        record.fee = fields.decimal(&mapping.fee)?;
        record.tax = fields.decimal(&mapping.tax)?;

        self.apply_common_fallbacks(fields, mapping, &mut record)?;
        if let Some(ref raw) = record.currency
            && crate::utils::currency::try_normalize(raw).is_none()
        {
            return Err(ImporterError::Conversion(
                "unrecognized currency, check currency mapping".into(),
            ));
        }
        self.map_statement_facts(fields, mapping, &mut record)?;
        self.fill_direction_type_extra(&mut record);

        Ok(record)
    }

    /// 把标准方向字段同步到 `extra.type`，便于规则按 `field: type` 匹配。
    ///
    /// 仅在 `extra.type` 缺失时回填，不覆盖显式映射值。
    fn fill_direction_type_extra(&self, record: &mut RawRecord) {
        if record.extra.contains_key("type") {
            return;
        }

        let direction = record.split_direction.or_else(|| {
            record
                .transaction_type
                .as_deref()
                .and_then(CashflowDirection::parse)
        });
        if let Some(direction) = direction {
            record.set_extra("type", direction.label());
        }
    }

    /// 对常见银行导出列做兜底推断，提升不同表头变体的兼容性。
    fn apply_common_fallbacks(
        &self,
        fields: &Fields<'_>,
        mapping: &FieldMapping,
        record: &mut RawRecord,
    ) -> ImporterResult<()> {
        if record.date.is_none() {
            record.date = DATE_FALLBACK_KEYS
                .into_iter()
                .filter_map(|key| fields.get(key))
                .find_map(|value| self.parse_date(value, &mapping.date_formats).map(|d| d.0));
        }

        let (amount, direction) = if fields.layout == Some(super::Layout::CcbSigned) {
            let Some(amount) = record.amount.take().filter(|v| !v.is_zero()) else {
                return Err(ImporterError::Conversion(
                    "missing or zero signed 交易金额".into(),
                ));
            };
            if record.currency.is_none() {
                return Err(ImporterError::Conversion("missing 币别".into()));
            }
            if amount.is_sign_negative() {
                Self::split_amount(None, Some(amount))?
            } else {
                Self::split_amount(Some(amount), None)?
            }
        } else if mapping.income_amount.is_some() {
            let income = fields.decimal(&mapping.income_amount)?;
            let expense = fields.decimal(&mapping.expense_amount)?;
            Self::split_amount(income, expense)?
        } else if record.amount.is_none() || record.transaction_type.is_none() {
            self.infer_split_amount_and_direction(fields)?
        } else {
            return Ok(());
        };
        record.amount = record.amount.or(amount);
        record.split_direction = direction;
        if let Some(direction) = direction {
            record
                .transaction_type
                .get_or_insert_with(|| direction.label().to_owned());
        }
        Ok(())
    }

    /// 读取"支出/收入"分列结构并推断金额与方向。
    fn infer_split_amount_and_direction(
        &self,
        fields: &Fields<'_>,
    ) -> ImporterResult<(Option<Decimal>, Option<CashflowDirection>)> {
        // Never mix original and booked currency, even if only one side is present.
        let read = |key: &str| {
            fields
                .get(key)
                .map(|s| {
                    parse_decimal(s).ok_or_else(|| {
                        ImporterError::Conversion(format!("invalid decimal in column '{key}'"))
                    })
                })
                .transpose()
        };
        match fields.split {
            Some((credit, debit)) => Self::split_amount(read(credit)?, read(debit)?),
            None => Ok((None, None)),
        }
    }

    pub(super) fn find_split_columns(
        columns: &std::collections::HashMap<&str, usize>,
    ) -> Option<(&'static str, &'static str)> {
        let pairs = [
            ("记账金额(收入)", "记账金额(支出)"),
            ("记账金额（收入）", "记账金额（支出）"),
            ("收入", "支出"),
            ("入账金额", "出账金额"),
            ("入账", "出账"),
            ("贷方金额", "借方金额"),
            ("贷方发生额", "借方发生额"),
            ("credit", "debit"),
            ("credit_amount", "debit_amount"),
            ("deposit", "withdrawal"),
            ("交易金额(收入)", "交易金额(支出)"),
            ("交易金额（收入）", "交易金额（支出）"),
        ];
        pairs
            .into_iter()
            .find(|(c, d)| columns.contains_key(c) || columns.contains_key(d))
    }

    fn split_amount(
        income: Option<Decimal>,
        expense: Option<Decimal>,
    ) -> ImporterResult<(Option<Decimal>, Option<CashflowDirection>)> {
        match (
            income.filter(|v| !v.is_zero()),
            expense.filter(|v| !v.is_zero()),
        ) {
            (Some(_), Some(_)) => Err(ImporterError::Conversion(
                "both income and expense are nonzero, cannot infer direction".into(),
            )),
            (Some(v), None) => Ok((Some(v.abs()), Some(CashflowDirection::Income))),
            (None, Some(v)) => Ok((Some(v.abs()), Some(CashflowDirection::Expense))),
            _ => Ok((None, None)),
        }
    }

    // Compatibility with explicit legacy mappings stops at the input boundary.
    // No rule metadata is available here. netPnl is never a cost.
    fn map_statement_facts(
        &self,
        fields: &Fields<'_>,
        mapping: &FieldMapping,
        row: &mut RawRecord,
    ) -> ImporterResult<()> {
        use crate::model::transaction::SplitTerms;

        if let Some(spec) = &mapping.commission_date
            && let Some(raw) = fields.resolve(spec)
        {
            row.commission_date = Some(
                self.parse_date(raw, &mapping.date_formats)
                    .ok_or_else(|| ImporterError::Conversion("invalid commission_date".into()))?
                    .0,
            );
        }
        let split = mapping.symbol.is_some() && row.is_split();
        let mut legacy = None;
        for (key, index, canonical) in fields.extra {
            let Some(raw) = fields.cell(*index) else {
                continue;
            };
            let mut value = None;
            match canonical.as_str() {
                "commissionDate" | "entrustDate" => {
                    let date = self.parse_date(raw, &mapping.date_formats).map(|v| v.0);
                    if date.is_none() && row.symbol.is_some() {
                        return Err(ImporterError::Conversion("invalid commission_date".into()));
                    }
                    if row.commission_date.is_some() && row.commission_date != date {
                        return Err(ImporterError::Conversion(
                            "conflicting commission_date aliases".into(),
                        ));
                    }
                    row.commission_date = date;
                }
                "payTime" => {
                    if let Some(normalized) = normalize_time_text(raw) {
                        let time = chrono::NaiveTime::parse_from_str(&normalized, "%H:%M:%S").ok();
                        if row.symbol.is_some()
                            && row.executed_at.is_some()
                            && row.executed_at != time
                        {
                            return Err(ImporterError::Conversion(
                                "conflicting execution times".into(),
                            ));
                        }
                        row.executed_at = row.executed_at.or(time);
                        value = Some(normalized);
                    }
                }
                "position" if split => {
                    let position = parse_decimal(raw).ok_or_else(|| {
                        ImporterError::Conversion("invalid split position".into())
                    })?;
                    if legacy.is_some_and(|other| other != position) {
                        return Err(ImporterError::Conversion(
                            "conflicting split position aliases".into(),
                        ));
                    }
                    legacy = Some(position);
                }
                "orderId" => match &row.reference {
                    Some(id) if id != raw => {
                        return Err(ImporterError::Conversion(
                            "conflicting reference and orderId".into(),
                        ));
                    }
                    None => row.reference = Some(raw.to_owned()),
                    _ => {}
                },
                "type" if row.transaction_type.is_none() && row.split_direction.is_none() => {
                    row.split_direction = CashflowDirection::parse(raw);
                }
                _ => {}
            }
            let value = value.unwrap_or_else(|| raw.to_owned());
            crate::utils::metadata::insert_unique(&mut row.extra, (*key).to_owned(), value)?;
        }
        if split {
            let explicit = fields.decimal(&mapping.split_new_quantity)?;
            if matches!((explicit, legacy), (Some(a), Some(b)) if a != b) {
                return Err(ImporterError::Conversion(
                    "conflicting split_new_quantity and position".into(),
                ));
            }
            row.split = Some(Box::new(SplitTerms {
                new_quantity: explicit.or(legacy).ok_or_else(|| {
                    ImporterError::Conversion("missing split_new_quantity".into())
                })?,
                total_cost: fields.decimal(&mapping.split_total_cost)?,
            }));
        }
        Ok(())
    }
}
