//! 白盒数据集端到端回归。
//!
//! 对 `testsets/` 下六个常用现金流供应商的数据集，走完整导入链路：
//! 读取 → 映射 → 规则（空规则）→ 分录生成 → Beancount 写出。
//!
//! 断言目标：
//! - 严格模式下无解析/转换失败（任何坏行都会让 `run` 返回错误）；
//! - 交易条数与数据集数据行数一致；
//! - 方向关键词、千分位金额、状态/扩展字段元数据按预期落到输出中。
//!
//! 说明：数据集使用 `testsets/config/` + `testsets/mapping/` 的回归专用配置，
//! 与发布模板 `config/` + `mapping/` 相互独立，避免真实导出格式调整反复打断白盒回归。

use std::fs;
use std::path::{Path, PathBuf};

use beancount_importer_rust::{
    interface::provider::parse_tabular_source,
    model::{
        config::{provider::ProviderConfig, tabular_options::TabularOptions},
        mapping::field_mapping::FieldMapping,
    },
    runtime::{
        cli::{Cli, log_level::LogLevel},
        run,
    },
};
use regex::Regex;

/// 单个供应商的白盒回归用例。
struct Case {
    /// provider 注册名。
    provider: &'static str,
    /// 回归专用 provider 配置。
    config: &'static str,
    /// 白盒数据集路径。
    source: &'static str,
    /// 期望写出的交易条数。
    expected_txns: usize,
    /// 期望的 `source` 元数据（provider display_name）。
    source_label: &'static str,
    /// `case=status-success` 行的状态文本。
    success_status: &'static str,
    /// `case=amount-format` 行解析后的金额文本。
    amount_case_amount: &'static str,
    /// 银行类数据集额外断言 `channel` 元数据；钱包/第三方支付为 `None`。
    channel: Option<&'static str>,
}

const CASES: &[Case] = &[
    Case {
        provider: "alipay",
        config: "testsets/config/third_party/alipay.yml",
        source: "testsets/支付宝交易明细测试数据集.csv",
        expected_txns: 23,
        source_label: "支付宝",
        success_status: "交易成功",
        amount_case_amount: "1234.56",
        channel: None,
    },
    Case {
        provider: "wechat",
        config: "testsets/config/third_party/wechat.yml",
        source: "testsets/微信支付账单测试数据集.csv",
        expected_txns: 23,
        source_label: "微信",
        success_status: "支付成功",
        amount_case_amount: "1234.56",
        channel: None,
    },
    Case {
        provider: "jd",
        config: "testsets/config/third_party/jd.yml",
        source: "testsets/京东交易流水测试数据集.csv",
        expected_txns: 22,
        source_label: "京东",
        success_status: "交易成功",
        amount_case_amount: "1099.90",
        channel: None,
    },
    Case {
        provider: "mt",
        config: "testsets/config/third_party/mt.yml",
        source: "testsets/美团账单测试数据集.csv",
        expected_txns: 22,
        source_label: "美团",
        success_status: "交易成功",
        amount_case_amount: "1200.30",
        channel: None,
    },
    Case {
        provider: "icbc",
        config: "testsets/config/banks/icbc.yml",
        source: "testsets/工商银行交易明细测试数据集.csv",
        expected_txns: 23,
        source_label: "工商银行",
        success_status: "交易成功",
        amount_case_amount: "1020.40",
        channel: Some("手机银行"),
    },
    Case {
        provider: "ccb",
        config: "testsets/config/banks/ccb.yml",
        source: "testsets/建设银行交易明细测试数据集.csv",
        expected_txns: 23,
        source_label: "建设银行",
        success_status: "交易成功",
        amount_case_amount: "2520.80",
        channel: Some("手机银行"),
    },
];

/// 构造一次白盒导入的 CLI 参数。
fn build_cli(case: &Case, output: &Path) -> Cli {
    Cli {
        provider: Some(case.provider.to_string()),
        source: Some(PathBuf::from(case.source)),
        config: PathBuf::from(case.config),
        global_config: Some(PathBuf::from("testsets/config/global.yml")),
        mapping: None,
        output: Some(output.to_path_buf()),
        log_level: LogLevel::Error,
        quiet: false,
        verbose: false,
        strict: true,
        batch: None,
    }
}

/// 找出包含指定标记的那一笔交易块（交易之间以空行分隔）。
fn transaction_block<'a>(content: &'a str, needle: &str) -> &'a str {
    content
        .split("\n\n")
        .find(|block| block.contains(needle))
        .unwrap_or_else(|| panic!("no transaction block contains {needle:?}"))
}

/// 用各自的白盒配置运行六家供应商，逐项核对交易笔数、借贷方向、金额和来源信息。
#[test]
fn whitebox_testsets_import_end_to_end_in_strict_mode() {
    let output_dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::create_dir_all(output_dir).expect("create e2e output directory");

    let transaction_header = Regex::new(r"(?m)^\d{4}-\d{2}-\d{2} \* ").expect("valid regex");

    for case in CASES {
        let output = output_dir.join(format!("e2e-{}.bean", case.provider));
        let _ = fs::remove_file(&output);

        run(build_cli(case, &output)).unwrap_or_else(|error| {
            panic!(
                "provider '{}' failed in strict mode: {error}",
                case.provider
            )
        });

        let content = fs::read_to_string(&output).unwrap_or_else(|error| {
            panic!(
                "provider '{}' did not write {}: {error}",
                case.provider,
                output.display()
            )
        });

        let count = transaction_header.find_iter(&content).count();
        assert_eq!(
            count, case.expected_txns,
            "provider '{}' transaction count",
            case.provider
        );

        assert!(
            content.contains(&format!("source: \"{}\"", case.source_label)),
            "provider '{}' should emit source metadata",
            case.provider
        );

        // 支出方向：金额为正但方向为「支出/转出」时，借方应是费用账户。
        let expense_block = transaction_block(&content, "note: \"case=direction-expense\"");
        assert!(
            expense_block.contains("Expenses:"),
            "provider '{}' direction-expense should debit an Expenses account",
            case.provider
        );

        // 收入方向：借方是资产账户，贷方应为收入账户。
        let income_block = transaction_block(&content, "note: \"case=direction-income\"");
        assert!(
            income_block.contains("Income:"),
            "provider '{}' direction-income should credit an Income account",
            case.provider
        );

        // 金额清洗：千分位与货币符号应被解析成纯数值。
        let amount_block = transaction_block(&content, "note: \"case=amount-format\"");
        assert!(
            amount_block.contains(&format!("{} CNY", case.amount_case_amount)),
            "provider '{}' amount-format should parse to {} CNY, block:\n{}",
            case.provider,
            case.amount_case_amount,
            amount_block
        );

        // 扩展字段：状态、单号、对手方与备注都应进入 metadata。
        let success_block = transaction_block(&content, "note: \"case=status-success\"");
        assert!(
            success_block.contains(&format!("status: \"{}\"", case.success_status)),
            "provider '{}' should emit status metadata",
            case.provider
        );
        for key in ["orderId", "peer", "note"] {
            assert!(
                success_block.contains(&format!("{key}: \"")),
                "provider '{}' should emit {key} metadata",
                case.provider
            );
        }
        if let Some(channel) = case.channel {
            assert!(
                success_block.contains(&format!("channel: \"{channel}\"")),
                "provider '{}' should emit channel metadata",
                case.provider
            );
        }
    }
}

/// 把预期表头位置故意提前一行，验证自动恢复不会漏掉首笔交易。
#[test]
fn alipay_recovers_a_header_when_skip_header_lines_is_one_row_early() {
    let mapping: FieldMapping =
        serde_yaml::from_str(include_str!("../testsets/mapping/third_party/alipay.yml"))
            .expect("Alipay mapping should parse");
    let config = ProviderConfig {
        tabular_options: TabularOptions {
            flexible: true,
            ..TabularOptions::default()
        },
        skip_header_lines: 23,
        has_header_row: true,
        ..ProviderConfig::default()
    };

    let records = parse_tabular_source(
        Path::new("testsets/支付宝交易明细测试数据集.csv"),
        &mapping,
        &config,
        true,
    )
    .expect("header recovery should parse the Alipay sample");

    assert_eq!(records.len(), 23);
    assert_eq!(records[0].source_line, 26);
    assert_eq!(records[0].date, chrono::NaiveDate::from_ymd_opt(2026, 3, 1));
}

/// 无日期无金额的单格尾注在严格和普通模式下都不应产生交易。
#[test]
fn ccb_footer_without_date_or_amount_is_ignored_in_both_modes() {
    let path = std::env::temp_dir().join(format!(
        "beancount-importer-ccb-footer-{}.csv",
        std::process::id()
    ));
    fs::write(
        &path,
        "交易时间,交易金额,备注\n2026-03-01 10:00:00,520.00,交易成功\n以上数据仅供参考|具体内容请以柜台为准\n",
    )
    .expect("write CCB footer fixture");

    let mapping: FieldMapping = serde_yaml::from_str(
        "date: 交易时间\namount: 交易金额\ndate_formats: ['%Y-%m-%d %H:%M:%S']\n",
    )
    .expect("CCB mapping should parse");

    for strict_mode in [false, true] {
        let config = ProviderConfig {
            tabular_options: TabularOptions {
                flexible: true,
                ..TabularOptions::default()
            },
            has_header_row: true,
            ..ProviderConfig::default()
        };
        let records = parse_tabular_source(&path, &mapping, &config, strict_mode)
            .expect("CCB footer should not cause a parse failure");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].source_line, 2);
    }

    fs::remove_file(path).expect("remove CCB footer fixture");
}
