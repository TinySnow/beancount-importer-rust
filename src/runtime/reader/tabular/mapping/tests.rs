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
use crate::runtime::reader::tabular::{
    TabularRecordReader,
    table::{RowData, TabularData},
};

#[test]
fn strict_mode_fails_on_field_count_mismatch() {
    let reader = TabularRecordReader::new(TabularOptions::default(), 0, true, true);
    let table = TabularData {
        source_name: "CSV",
        headers: vec!["A".to_string(), "B".to_string()],
        rows: vec![RowData {
            line_no: 2,
            cells: vec!["value".to_string()],
        }],
        pre_parse_errors: 0,
    };

    let result = reader.map_table_to_records(table, None);
    assert!(
        result.is_err(),
        "strict mode should fail on field count mismatch"
    );
}

#[test]
fn strict_mode_fails_on_mapping_error() {
    let reader = TabularRecordReader::new(TabularOptions::default(), 0, true, true);

    let mapping = FieldMapping {
        payee: Some(FieldSpec::Detailed(DetailedFieldSpec {
            column: "A".to_string(),
            default: None,
            transform: None,
            regex_extract: Some("(".to_string()),
        })),
        ..FieldMapping::default()
    };

    let table = TabularData {
        source_name: "CSV",
        headers: vec!["A".to_string()],
        rows: vec![RowData {
            line_no: 2,
            cells: vec!["value".to_string()],
        }],
        pre_parse_errors: 0,
    };

    let result = reader.map_table_to_records(table, Some(&mapping));
    assert!(result.is_err(), "strict mode should fail on mapping error");
}

#[test]
fn invalid_regex_is_a_configuration_error_even_in_non_strict_mode() {
    let reader = TabularRecordReader::new(TabularOptions::default(), 0, true, false);

    let mapping = FieldMapping {
        payee: Some(FieldSpec::Detailed(DetailedFieldSpec {
            column: "A".to_string(),
            default: None,
            transform: None,
            regex_extract: Some("(".to_string()),
        })),
        ..FieldMapping::default()
    };

    let table = TabularData {
        source_name: "CSV",
        headers: vec!["A".to_string()],
        rows: vec![RowData {
            line_no: 2,
            cells: vec!["value".to_string()],
        }],
        pre_parse_errors: 0,
    };

    let error = reader
        .map_table_to_records(table, Some(&mapping))
        .unwrap_err();
    assert!(error.to_string().contains("invalid regex_extract"));
}

#[test]
fn normalizes_excel_equals_quoted_literals() {
    assert_eq!(normalize_cell_value("=\"0\""), "0");
    assert_eq!(normalize_cell_value("=\"0.00\""), "0.00");
    assert_eq!(normalize_cell_value("=\"240599141221\""), "240599141221");
    assert_eq!(normalize_cell_value("  =\"abc\"  "), "abc");
    assert_eq!(normalize_cell_value("=SUM(A1:A3)"), "=SUM(A1:A3)");
}

#[test]
fn maps_amount_and_extra_fields_after_excel_literal_normalization() {
    let reader = TabularRecordReader::new(TabularOptions::default(), 0, true, false);

    let mut mapping = FieldMapping {
        amount: Some(FieldSpec::Simple("amount".to_string())),
        ..FieldMapping::default()
    };
    mapping
        .extra_fields
        .insert("productAccount".to_string(), "product".to_string());

    let table = TabularData {
        source_name: "CSV",
        headers: vec!["amount".to_string(), "product".to_string()],
        rows: vec![RowData {
            line_no: 2,
            cells: vec!["=\"0.00\"".to_string(), "=\"240599141221\"".to_string()],
        }],
        pre_parse_errors: 0,
    };

    let records = reader
        .map_table_to_records(table, Some(&mapping))
        .expect("mapping should succeed");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].amount, Some(Decimal::new(0, 2)));
    assert_eq!(
        records[0].extra.get("productAccount").map(String::as_str),
        Some("240599141221")
    );
}

#[test]
fn parses_excel_serial_date_for_date_field() {
    let reader = TabularRecordReader::new(TabularOptions::default(), 0, true, false);

    let mapping = FieldMapping {
        date: Some(FieldSpec::Simple("交易时间".to_string())),
        amount: Some(FieldSpec::Simple("金额(元)".to_string())),
        ..FieldMapping::default()
    };

    let table = TabularData {
        source_name: "XLSX",
        headers: vec!["交易时间".to_string(), "金额(元)".to_string()],
        rows: vec![RowData {
            line_no: 19,
            cells: vec!["46110.56767361111".to_string(), "0.03".to_string()],
        }],
        pre_parse_errors: 0,
    };

    let records = reader
        .map_table_to_records(table, Some(&mapping))
        .expect("mapping should succeed");
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0].date,
        NaiveDate::from_ymd_opt(2026, 3, 29),
        "excel serial date should map to expected calendar date"
    );
}

#[test]
fn infers_date_amount_direction_and_payee_from_ccb_split_columns() {
    let reader = TabularRecordReader::new(TabularOptions::default(), 0, true, false);

    // 模拟旧映射列名与新网银导出列名不一致的场景。
    let mapping = FieldMapping {
        date: Some(FieldSpec::Simple("交易时间".to_string())),
        amount: Some(FieldSpec::Simple("交易金额".to_string())),
        payee: Some(FieldSpec::Simple("交易对方".to_string())),
        transaction_type: Some(FieldSpec::Simple("收/支".to_string())),
        narration: Some(FieldSpec::Simple("摘要".to_string())),
        date_formats: vec!["%Y-%m-%d".to_string()],
        ..FieldMapping::default()
    };

    let table = TabularData {
        source_name: "XLSX",
        headers: vec![
            "记账日".to_string(),
            "交易日期".to_string(),
            "交易时间".to_string(),
            "支出".to_string(),
            "收入".to_string(),
            "币种".to_string(),
            "摘要".to_string(),
            "对方户名".to_string(),
        ],
        rows: vec![
            RowData {
                line_no: 10,
                cells: vec![
                    "2026-03-29".to_string(),
                    "2026-03-29".to_string(),
                    "10:21:03".to_string(),
                    "35.20".to_string(),
                    "".to_string(),
                    "CNY".to_string(),
                    "餐饮消费".to_string(),
                    "某商户".to_string(),
                ],
            },
            RowData {
                line_no: 11,
                cells: vec![
                    "2026-03-30".to_string(),
                    "2026-03-30".to_string(),
                    "08:00:00".to_string(),
                    "".to_string(),
                    "100.00".to_string(),
                    "CNY".to_string(),
                    "工资入账".to_string(),
                    "公司账户".to_string(),
                ],
            },
        ],
        pre_parse_errors: 0,
    };

    let records = reader
        .map_table_to_records(table, Some(&mapping))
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

#[test]
fn infers_amount_and_direction_from_icbc_ledger_split_columns() {
    let reader = TabularRecordReader::new(TabularOptions::default(), 0, true, false);

    // 模拟工行“记账金额(收入/支出)”拆列，无独立收支标识列。
    let mapping = FieldMapping {
        date: Some(FieldSpec::Simple("交易日期".to_string())),
        narration: Some(FieldSpec::Simple("摘要".to_string())),
        date_formats: vec!["%Y-%m-%d".to_string()],
        ..FieldMapping::default()
    };

    let table = TabularData {
        source_name: "CSV",
        headers: vec![
            "交易日期".to_string(),
            "摘要".to_string(),
            "记账金额(收入)".to_string(),
            "记账金额(支出)".to_string(),
            "记账币种".to_string(),
            "对方户名".to_string(),
        ],
        rows: vec![
            RowData {
                line_no: 2,
                cells: vec![
                    "2026-03-29".to_string(),
                    "财付通转账".to_string(),
                    "2.77".to_string(),
                    "".to_string(),
                    "人民币".to_string(),
                    "财付通支付科技有限公司".to_string(),
                ],
            },
            RowData {
                line_no: 3,
                cells: vec![
                    "2026-03-29".to_string(),
                    "消费".to_string(),
                    "".to_string(),
                    "2,010.00".to_string(),
                    "人民币".to_string(),
                    "支付宝（中国）网络技术有限公司".to_string(),
                ],
            },
        ],
        pre_parse_errors: 0,
    };

    let records = reader
        .map_table_to_records(table, Some(&mapping))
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

#[test]
fn infers_amount_and_direction_from_dzccb_inout_columns() {
    let reader = TabularRecordReader::new(TabularOptions::default(), 0, true, false);

    let mapping = FieldMapping {
        date: Some(FieldSpec::Simple("交易日期".to_string())),
        narration: Some(FieldSpec::Simple("交易摘要".to_string())),
        date_formats: vec!["%Y-%m-%d".to_string()],
        ..FieldMapping::default()
    };

    let table = TabularData {
        source_name: "XLSX",
        headers: vec![
            "交易日期".to_string(),
            "出账金额".to_string(),
            "入账金额".to_string(),
            "交易摘要".to_string(),
            "对方户名".to_string(),
        ],
        rows: vec![
            RowData {
                line_no: 2,
                cells: vec![
                    "2026-03-06".to_string(),
                    "2000.00".to_string(),
                    "".to_string(),
                    "跨行转出".to_string(),
                    "某对手A".to_string(),
                ],
            },
            RowData {
                line_no: 3,
                cells: vec![
                    "2026-03-19".to_string(),
                    "".to_string(),
                    "8000.00".to_string(),
                    "跨行转入".to_string(),
                    "某对手B".to_string(),
                ],
            },
        ],
        pre_parse_errors: 0,
    };

    let records = reader
        .map_table_to_records(table, Some(&mapping))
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

#[test]
fn keeps_explicit_type_extra_without_overwrite() {
    let reader = TabularRecordReader::new(TabularOptions::default(), 0, true, false);

    let mut mapping = FieldMapping {
        date: Some(FieldSpec::Simple("交易日期".to_string())),
        narration: Some(FieldSpec::Simple("摘要".to_string())),
        date_formats: vec!["%Y-%m-%d".to_string()],
        ..FieldMapping::default()
    };
    mapping
        .extra_fields
        .insert("type".to_string(), "业务方向".to_string());

    let table = TabularData {
        source_name: "CSV",
        headers: vec![
            "交易日期".to_string(),
            "摘要".to_string(),
            "业务方向".to_string(),
            "记账金额(收入)".to_string(),
            "记账金额(支出)".to_string(),
        ],
        rows: vec![RowData {
            line_no: 2,
            cells: vec![
                "2026-03-29".to_string(),
                "财付通转账".to_string(),
                "手工方向".to_string(),
                "2.77".to_string(),
                "".to_string(),
            ],
        }],
        pre_parse_errors: 0,
    };

    let records = reader
        .map_table_to_records(table, Some(&mapping))
        .expect("mapping should succeed");
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0].extra.get("type").map(String::as_str),
        Some("手工方向")
    );
}

#[test]
fn normalizes_pay_time_from_excel_serial_extra_field() {
    let reader = TabularRecordReader::new(TabularOptions::default(), 0, true, false);

    let mut mapping = FieldMapping {
        date: Some(FieldSpec::Simple("交易时间".to_string())),
        amount: Some(FieldSpec::Simple("金额".to_string())),
        date_formats: vec!["%Y-%m-%d %H:%M:%S".to_string()],
        ..FieldMapping::default()
    };
    mapping
        .extra_fields
        .insert("payTime".to_string(), "交易时间".to_string());

    let table = TabularData {
        source_name: "XLSX",
        headers: vec!["交易时间".to_string(), "金额".to_string()],
        rows: vec![RowData {
            line_no: 2,
            cells: vec!["46110.5".to_string(), "10".to_string()],
        }],
        pre_parse_errors: 0,
    };

    let records = reader
        .map_table_to_records(table, Some(&mapping))
        .expect("mapping should succeed");
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0].extra.get("payTime").map(String::as_str),
        Some("12:00:00")
    );
}

#[test]
fn normalizes_pay_time_from_datetime_text_extra_field() {
    let reader = TabularRecordReader::new(TabularOptions::default(), 0, true, false);

    let mut mapping = FieldMapping {
        date: Some(FieldSpec::Simple("交易时间".to_string())),
        amount: Some(FieldSpec::Simple("金额".to_string())),
        date_formats: vec!["%Y-%m-%d %H:%M:%S".to_string()],
        ..FieldMapping::default()
    };
    mapping
        .extra_fields
        .insert("payTime".to_string(), "交易时间".to_string());

    let table = TabularData {
        source_name: "CSV",
        headers: vec!["交易时间".to_string(), "金额".to_string()],
        rows: vec![RowData {
            line_no: 2,
            cells: vec!["2026-03-06 14:37:15".to_string(), "10".to_string()],
        }],
        pre_parse_errors: 0,
    };

    let records = reader
        .map_table_to_records(table, Some(&mapping))
        .expect("mapping should succeed");
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0].extra.get("payTime").map(String::as_str),
        Some("14:37:15")
    );
}

#[test]
fn footer_without_date_or_amount_is_skipped_in_strict_and_non_strict_modes() {
    let mapping = FieldMapping {
        date: Some(FieldSpec::Simple("交易时间".to_string())),
        amount: Some(FieldSpec::Simple("交易金额".to_string())),
        date_formats: vec!["%Y-%m-%d %H:%M:%S".to_string()],
        ..FieldMapping::default()
    };

    for strict_mode in [false, true] {
        let reader = TabularRecordReader::new(TabularOptions::default(), 0, true, strict_mode);
        let table = TabularData {
            source_name: "XLSX",
            headers: vec![
                "交易时间".to_string(),
                "交易金额".to_string(),
                "备注".to_string(),
            ],
            rows: vec![
                RowData {
                    line_no: 7,
                    cells: vec![
                        "2026-03-01 10:00:00".to_string(),
                        "520.00".to_string(),
                        "交易成功".to_string(),
                    ],
                },
                // calamine may trim trailing empty cells from this footer row.
                RowData {
                    line_no: 9,
                    cells: vec!["以上数据仅供参考|具体内容请以柜台为准".to_string()],
                },
            ],
            pre_parse_errors: 0,
        };

        let records = reader
            .map_table_to_records(table, Some(&mapping))
            .expect("footer should be ignored in either strictness mode");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].source_line, 7);
    }
}

#[test]
fn amount_without_date_is_not_treated_as_a_footer() {
    let reader = TabularRecordReader::new(TabularOptions::default(), 0, true, true);
    let mapping = FieldMapping {
        date: Some(FieldSpec::Simple("交易时间".to_string())),
        amount: Some(FieldSpec::Simple("交易金额".to_string())),
        ..FieldMapping::default()
    };
    let table = TabularData {
        source_name: "XLSX",
        headers: vec!["交易时间".to_string(), "交易金额".to_string()],
        rows: vec![RowData {
            line_no: 8,
            cells: vec!["".to_string(), "520.00".to_string()],
        }],
        pre_parse_errors: 0,
    };

    let records = reader
        .map_table_to_records(table, Some(&mapping))
        .expect("mapping stage should retain the row for transform validation");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].amount, Some(dec!(520.00)));
    assert_eq!(records[0].date, None);
}

#[test]
fn multi_column_without_date_or_amount_is_not_silently_filtered() {
    let reader = TabularRecordReader::new(TabularOptions::default(), 0, true, true);
    let mapping = FieldMapping {
        date: Some(FieldSpec::Simple("交易时间".to_string())),
        amount: Some(FieldSpec::Simple("交易金额".to_string())),
        narration: Some(FieldSpec::Simple("摘要".to_string())),
        ..FieldMapping::default()
    };
    let table = TabularData {
        source_name: "XLSX",
        headers: vec![
            "交易时间".to_string(),
            "交易金额".to_string(),
            "摘要".to_string(),
            "渠道".to_string(),
        ],
        rows: vec![RowData {
            line_no: 8,
            cells: vec![
                "".to_string(),
                "".to_string(),
                "中段说明".to_string(),
                "手机银行".to_string(),
            ],
        }],
        pre_parse_errors: 0,
    };

    let records = reader
        .map_table_to_records(table, Some(&mapping))
        .expect("multi-column row should retain the original mapping behavior");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].date, None);
    assert_eq!(records[0].amount, None);
}
