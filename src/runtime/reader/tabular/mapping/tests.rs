//! `tabular::mapping` 回归测试集。
//!
//! 覆盖点包括：
//! - 严格/非严格模式在字段数量错误、映射错误下的行为差异；
//! - Excel 文本字面量归一化；
//! - 常见银行导出列（分栏金额、日期、方向）的兜底推断逻辑。

use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

use crate::model::{
    config::tabular_options::TabularOptions,
    mapping::{
        field_mapping::FieldMapping,
        field_spec::{DetailedFieldSpec, FieldSpec},
    },
};

use super::mapper::normalize_cell_value;
use crate::runtime::reader::tabular::{RowData, TabularRecordReader};

/// 构造单列映射，便于各测试只替换待验证字段。
fn column(name: &str) -> Option<FieldSpec> {
    Some(FieldSpec::Simple(name.to_owned()))
}

/// 让合成数据复用真实 CSV 和工作簿的逐行映射路径。
fn sample(
    strict: bool,
    mapping: Option<&FieldMapping>,
    format: &str,
    headers: &[&str],
    rows: &[(usize, &[&str])],
) -> crate::error::ImporterResult<Vec<crate::model::data::raw_record::RawRecord>> {
    let reader = TabularRecordReader::new(TabularOptions::default(), 0, true, strict);
    let strings = |values: &[&str]| values.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let mut rows = rows.iter();
    let mut records = Vec::new();
    reader.map_rows(
        format,
        &strings(headers),
        mapping,
        |row| {
            let Some(&(line_no, values)) = rows.next() else {
                return Ok(false);
            };
            *row = RowData {
                line_no,
                cells: strings(values),
            };
            Ok(true)
        },
        &mut |record| {
            records.push(record);
            Ok(())
        },
    )?;
    Ok(records)
}

/// 严格模式下有实值的宽度错位必须被拒绝。
#[test]
fn strict_mode_fails_on_field_count_mismatch() {
    let result = sample(true, None, "CSV", &["A", "B"], &[(2, &["value"])]);
    assert!(
        result.is_err(),
        "strict mode should fail on field count mismatch"
    );
}

/// 构造无法编译的提取表达式，区分配置错误和数据错误。
fn invalid_extraction() -> FieldMapping {
    FieldMapping {
        payee: Some(FieldSpec::Detailed(DetailedFieldSpec {
            column: "A".to_string(),
            default: None,
            transform: None,
            regex_extract: Some("(".to_string()),
        })),
        ..FieldMapping::default()
    }
}

/// 严格模式不能跳过映射失败的记录。
#[test]
fn strict_mode_fails_on_mapping_error() {
    let mapping = invalid_extraction();

    let result = sample(true, Some(&mapping), "CSV", &["A"], &[(2, &["value"])]);
    assert!(result.is_err(), "strict mode should fail on mapping error");
}

/// 错误正则影响整份配置，普通模式也必须停止。
#[test]
fn invalid_regex_is_a_configuration_error_even_in_non_strict_mode() {
    let mapping = invalid_extraction();

    let error = sample(false, Some(&mapping), "CSV", &["A"], &[(2, &["value"])]).unwrap_err();
    assert!(error.to_string().contains("invalid regex_extract"));
}

/// 展开 Excel 文字包装并保留内容。
#[test]
fn normalizes_excel_equals_quoted_literals() {
    assert_eq!(normalize_cell_value("=\"0\""), "0");
    assert_eq!(normalize_cell_value("=\"0.00\""), "0.00");
    assert_eq!(normalize_cell_value("=\"240599141221\""), "240599141221");
    assert_eq!(normalize_cell_value("  =\"abc\"  "), "abc");
    assert_eq!(normalize_cell_value("=SUM(A1:A3)"), "=SUM(A1:A3)");
}

/// 金额和扩展列都应读取去掉 Excel 包装后的文本。
#[test]
fn maps_amount_and_extra_fields_after_excel_literal_normalization() {
    let mut mapping = FieldMapping {
        amount: column("amount"),
        ..FieldMapping::default()
    };
    mapping
        .extra_fields
        .insert("productAccount".to_string(), "product".to_string());

    let records = sample(
        false,
        Some(&mapping),
        "CSV",
        &["amount", "product"],
        &[(2, &["=\"0.00\"", "=\"240599141221\""])],
    )
    .expect("mapping should succeed");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].amount, Some(Decimal::new(0, 2)));
    assert_eq!(
        records[0].extra.get("productAccount").map(String::as_str),
        Some("240599141221")
    );
}

/// 数字日期要能按 Excel 基准日解析。
#[test]
fn parses_excel_serial_date_for_date_field() {
    let mapping = FieldMapping {
        date: column("交易时间"),
        amount: column("金额(元)"),
        ..FieldMapping::default()
    };

    let records = sample(
        false,
        Some(&mapping),
        "XLSX",
        &["交易时间", "金额(元)"],
        &[(19, &["46110.56767361111", "0.03"])],
    )
    .expect("mapping should succeed");
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0].date,
        NaiveDate::from_ymd_opt(2026, 3, 29),
        "excel serial date should map to expected calendar date"
    );
}

/// 建行分列应补齐日期、金额、方向和对方。
#[test]
fn infers_date_amount_direction_and_payee_from_ccb_split_columns() {
    // 模拟旧映射列名与新网银导出列名不一致的场景。
    let mapping = FieldMapping {
        date: column("交易时间"),
        amount: column("交易金额"),
        payee: column("交易对方"),
        transaction_type: column("收/支"),
        narration: column("摘要"),
        date_formats: vec!["%Y-%m-%d".to_string()],
        ..FieldMapping::default()
    };

    let records = sample(
        false,
        Some(&mapping),
        "XLSX",
        &[
            "记账日",
            "交易日期",
            "交易时间",
            "支出",
            "收入",
            "币种",
            "摘要",
            "对方户名",
        ],
        &[
            (
                10,
                &[
                    "2026-03-29",
                    "2026-03-29",
                    "10:21:03",
                    "35.20",
                    "",
                    "CNY",
                    "餐饮消费",
                    "某商户",
                ],
            ),
            (
                11,
                &[
                    "2026-03-30",
                    "2026-03-30",
                    "08:00:00",
                    "",
                    "100.00",
                    "CNY",
                    "工资入账",
                    "公司账户",
                ],
            ),
        ],
    )
    .expect("mapping should succeed");
    assert_eq!(records.len(), 2);

    assert_eq!(records[0].date, NaiveDate::from_ymd_opt(2026, 3, 29));
    assert_eq!(records[0].amount, Some(dec!(35.20)));
    assert_eq!(records[0].transaction_type.as_deref(), Some("支出"));
    assert_eq!(records[0].payee.as_deref(), Some("某商户"));
    assert_eq!(records[0].currency.as_deref(), Some("CNY"));

    assert_eq!(records[1].date, NaiveDate::from_ymd_opt(2026, 3, 30));
    assert_eq!(records[1].amount, Some(dec!(100.00)));
    assert_eq!(records[1].transaction_type.as_deref(), Some("收入"));
    assert_eq!(records[1].payee.as_deref(), Some("公司账户"));
}

/// 工行优先用记账金额，不混入交易原币。
#[test]
fn infers_amount_and_direction_from_icbc_ledger_split_columns() {
    // 模拟工行“记账金额(收入/支出)”拆列，无独立收支标识列。
    let mapping = FieldMapping {
        date: column("交易日期"),
        narration: column("摘要"),
        date_formats: vec!["%Y-%m-%d".to_string()],
        ..FieldMapping::default()
    };

    let records = sample(
        false,
        Some(&mapping),
        "CSV",
        &[
            "交易日期",
            "摘要",
            "记账金额(收入)",
            "记账金额(支出)",
            "记账币种",
            "对方户名",
        ],
        &[
            (
                2,
                &[
                    "2026-03-29",
                    "财付通转账",
                    "2.77",
                    "",
                    "人民币",
                    "财付通支付科技有限公司",
                ],
            ),
            (
                3,
                &[
                    "2026-03-29",
                    "消费",
                    "",
                    "2,010.00",
                    "人民币",
                    "支付宝（中国）网络技术有限公司",
                ],
            ),
        ],
    )
    .expect("mapping should succeed");
    assert_eq!(records.len(), 2);

    assert_eq!(records[0].amount, Some(dec!(2.77)));
    assert_eq!(records[0].transaction_type.as_deref(), Some("收入"));
    assert_eq!(
        records[0].extra.get("type").map(String::as_str),
        Some("收入")
    );

    assert_eq!(records[1].amount, Some(dec!(2010.00)));
    assert_eq!(records[1].transaction_type.as_deref(), Some("支出"));
    assert_eq!(
        records[1].extra.get("type").map(String::as_str),
        Some("支出")
    );
}

/// 识别入账、出账列并按非零一侧选方向。
#[test]
fn infers_amount_and_direction_from_dzccb_inout_columns() {
    let mapping = FieldMapping {
        date: column("交易日期"),
        narration: column("交易摘要"),
        date_formats: vec!["%Y-%m-%d".to_string()],
        ..FieldMapping::default()
    };

    let records = sample(
        false,
        Some(&mapping),
        "XLSX",
        &["交易日期", "出账金额", "入账金额", "交易摘要", "对方户名"],
        &[
            (2, &["2026-03-06", "2000.00", "", "跨行转出", "某对手A"]),
            (3, &["2026-03-19", "", "8000.00", "跨行转入", "某对手B"]),
        ],
    )
    .expect("mapping should succeed");
    assert_eq!(records.len(), 2);

    assert_eq!(records[0].amount, Some(dec!(2000.00)));
    assert_eq!(records[0].transaction_type.as_deref(), Some("支出"));
    assert_eq!(
        records[0].extra.get("type").map(String::as_str),
        Some("支出")
    );

    assert_eq!(records[1].amount, Some(dec!(8000.00)));
    assert_eq!(records[1].transaction_type.as_deref(), Some("收入"));
    assert_eq!(
        records[1].extra.get("type").map(String::as_str),
        Some("收入")
    );
}

/// 显式 type 不能被自动推断覆盖。
#[test]
fn keeps_explicit_type_extra_without_overwrite() {
    let mut mapping = FieldMapping {
        date: column("交易日期"),
        narration: column("摘要"),
        date_formats: vec!["%Y-%m-%d".to_string()],
        ..FieldMapping::default()
    };
    mapping
        .extra_fields
        .insert("type".to_string(), "业务方向".to_string());

    let records = sample(
        false,
        Some(&mapping),
        "CSV",
        &[
            "交易日期",
            "摘要",
            "业务方向",
            "记账金额(收入)",
            "记账金额(支出)",
        ],
        &[(2, &["2026-03-29", "财付通转账", "手工方向", "2.77", ""])],
    )
    .expect("mapping should succeed");
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0].extra.get("type").map(String::as_str),
        Some("手工方向")
    );
}

/// 序列小数转换为可读的支付时间。
#[test]
fn normalizes_pay_time_from_excel_serial_extra_field() {
    let mut mapping = FieldMapping {
        date: column("交易时间"),
        amount: column("金额"),
        date_formats: vec!["%Y-%m-%d %H:%M:%S".to_string()],
        ..FieldMapping::default()
    };
    mapping
        .extra_fields
        .insert("payTime".to_string(), "交易时间".to_string());

    let records = sample(
        false,
        Some(&mapping),
        "XLSX",
        &["交易时间", "金额"],
        &[(2, &["46110.5", "10"])],
    )
    .expect("mapping should succeed");
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0].extra.get("payTime").map(String::as_str),
        Some("12:00:00")
    );
}

/// 完整日期时间只提取支付时刻。
#[test]
fn normalizes_pay_time_from_datetime_text_extra_field() {
    let mut mapping = FieldMapping {
        date: column("交易时间"),
        amount: column("金额"),
        date_formats: vec!["%Y-%m-%d %H:%M:%S".to_string()],
        ..FieldMapping::default()
    };
    mapping
        .extra_fields
        .insert("payTime".to_string(), "交易时间".to_string());

    let records = sample(
        false,
        Some(&mapping),
        "CSV",
        &["交易时间", "金额"],
        &[(2, &["2026-03-06 14:37:15", "10"])],
    )
    .expect("mapping should succeed");
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0].extra.get("payTime").map(String::as_str),
        Some("14:37:15")
    );
}

/// 无日期无金额的单格尾注在两种模式下均跳过。
#[test]
fn footer_without_date_or_amount_is_skipped_in_strict_and_non_strict_modes() {
    let mapping = FieldMapping {
        date: column("交易时间"),
        amount: column("交易金额"),
        date_formats: vec!["%Y-%m-%d %H:%M:%S".to_string()],
        ..FieldMapping::default()
    };

    for strict_mode in [false, true] {
        let records = sample(
            strict_mode,
            Some(&mapping),
            "XLSX",
            &["交易时间", "交易金额", "备注"],
            &[
                (7, &["2026-03-01 10:00:00", "520.00", "交易成功"]),
                // calamine 读取这条尾注时，可能省略末尾连续的空单元格。
                (9, &["以上数据仅供参考|具体内容请以柜台为准"]),
            ],
        )
        .expect("footer should be ignored in either strictness mode");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].source_line, 7);
    }
}

/// 金额即使独占一格也不能当说明丢弃。
#[test]
fn amount_without_date_is_not_treated_as_a_footer() {
    let mapping = FieldMapping {
        date: column("交易时间"),
        amount: column("交易金额"),
        ..FieldMapping::default()
    };
    let records = sample(
        true,
        Some(&mapping),
        "XLSX",
        &["交易时间", "交易金额"],
        &[(8, &["", "520.00"])],
    )
    .expect("mapping stage should retain the row for transform validation");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].amount, Some(dec!(520.00)));
    assert_eq!(records[0].date, None);
}

/// 多列缺项应交给错误处理，不能静默过滤。
#[test]
fn multi_column_without_date_or_amount_is_not_silently_filtered() {
    let mapping = FieldMapping {
        date: column("交易时间"),
        amount: column("交易金额"),
        narration: column("摘要"),
        ..FieldMapping::default()
    };
    let records = sample(
        true,
        Some(&mapping),
        "XLSX",
        &["交易时间", "交易金额", "摘要", "渠道"],
        &[(8, &["", "", "中段说明", "手机银行"])],
    )
    .expect("multi-column row should retain the original mapping behavior");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].date, None);
    assert_eq!(records[0].amount, None);
}
