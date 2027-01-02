//! 直接运行命令行程序，检查从读取、记账到文件提交的完整结果。
//!
//! 每个用例在独立目录里放置合成账单和配置。跨期用例会把上期真正写出的文本交给下期，
//! 这样才能发现只在日期回读、金额格式化或批次顺序上出现的错误。
//! 失败用例还检查旧文件、标准输出和诊断，防止返回了错误却已产生不可撤回的副作用。
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

struct Case(PathBuf);
impl Case {
    /// 用进程号和递增序号分隔并行用例，避免同名账本和临时文件互相干扰。
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "ledger-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    /// 把配置、源表或历史账本写进本用例的目录。
    fn put(&self, file: &str, value: &str) {
        fs::write(self.0.join(file), value).unwrap();
    }
    /// 读回目标文件，用于核对导入结果或确认失败后仍是旧内容。
    fn ledger(&self) -> String {
        fs::read_to_string(self.0.join("out.bean")).unwrap()
    }
    /// 启动 Cargo 编译出的真实命令行程序，隔离当前目录并分别捕获两个输出流。
    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_beancount-importer-rust"))
            .args(args)
            .current_dir(&self.0)
            .output()
            .unwrap()
    }
    /// 用约定的源表名和输出名发起一次严格导入。
    fn import(&self, provider: &str) -> Output {
        self.run(&[
            "-p", provider, "-s", "rows.csv", "-o", "out.bean", "--strict",
        ])
    }
    /// 失败时同时核对报错原因、旧文件和临时文件，防止只返回非零状态却已经覆盖账本。
    fn expect_error(&self, result: Output, text: &str) {
        let err = String::from_utf8_lossy(&result.stderr);
        assert!(
            !result.status.success() && err.contains(text),
            "expected {text}, got {err}"
        );
        assert_eq!(self.ledger(), "previous ledger");
        assert!(!self.0.join("out.bean.importing").exists());
    }
}
impl Drop for Case {
    /// 释放本用例创建的目录，避免下一次运行读到旧文件。
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
/// 检查真实进程的退出状态，失败时显示合成用例的诊断。
fn success(result: Output) {
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

/// 工行必须使用记账金额。两侧同时非零时不能选择其中一侧继续。
#[test]
fn icbc_debits_the_booked_amount_and_refuses_ambiguous_debits() {
    let case = Case::new();
    // 不传自定义映射，直接检查程序内嵌的发布模板。
    let header = "交易日期,对方户名,交易场所,交易金额(支出),交易币种,记账金额(支出),记账金额(收入),记账币种\n";
    case.put(
        "rows.csv",
        &format!("{header}2026-05-01,Store,HK,100,USD,720,,CNY\n"),
    );
    success(case.import("icbc"));
    let ledger = case.ledger();
    assert!(ledger.contains("Assets:ICBC  -720.00 CNY"), "{ledger}");
    assert!(ledger.contains("Expenses:Unknown  720.00 CNY"));
    case.put("out.bean", "previous ledger");
    case.put(
        "rows.csv",
        &format!("{header}2026-05-01,Store,HK,100,USD,720,1,CNY\n"),
    );
    case.expect_error(case.import("icbc"), "both income and expense");
}

const TRADES: &str = "date: day\ntransaction_type: side\nsymbol: symbol\nquantity: units\nunit_price: price\nreference: id\nfee: fee\ncurrency: ccy\n";
const HEADER: &str = "day,side,symbol,units,price,id,fee,ccy\n";

/// 即使没有历史文件，也要按源成交时间匹配当期买入，并纳入手续费。
#[test]
fn same_day_fifo_uses_source_times_and_fees_without_any_seed() {
    let case = Case::new();
    case.put("trade.yml", TRADES);
    case.put("config.yml","mapping_file: trade.yml\nrules:\n  - conditions: [{field: transaction_type, equals: sell}]\n    action: {metadata: {fee: '999', orderId: '0'}}\n");
    case.put("rows.csv",&format!("{HEADER}2026-06-01 11:00:00,sell,XYZ,150,15,1,2,USD\n2026-06-01 10:00:00,buy,XYZ,100,12,2,0,USD\n2026-06-01 09:00:00,buy,XYZ,100,10,3,0,USD\n"));
    success(case.import("futu"));
    let ledger = case.ledger();
    for expected in [
        "-100.00 XYZ {10 USD, 2026-06-01}",
        "-50.00 XYZ {12 USD, 2026-06-01}",
        "grossPnl: 650",
        "feeTotal: 2",
        "netPnl: 648",
        "2248.00 USD",
        "Expenses:Investing:Fees  2.00 USD",
    ] {
        assert!(ledger.contains(expected), "missing {expected} in {ledger}");
    }
}

/// 乱序和重复指定的历史路径不能重复入库，成本币种也不能混算。
#[test]
fn seed_order_duplicates_and_currency_mismatch_do_not_corrupt_basis() {
    let case = Case::new();
    case.put("trade.yml", TRADES);
    case.put(
        "config.yml",
        "mapping_file: trade.yml\ninventory_seed_files: [a.bean, a.bean, z.bean]\n",
    );
    case.put(
        "a.bean",
        "2026-01-02 * \"second\"\n  Assets:Investments  1 XYZ {12 USD}\n",
    );
    case.put(
        "z.bean",
        "2026-01-01 * \"first\"\n  Assets:Investments  1 XYZ {10 USD}\n",
    );
    case.put(
        "rows.csv",
        &format!("{HEADER}2026-02-01,sell,XYZ,1,15,1,0,USD\n2026-02-02,sell,XYZ,2,15,2,0,USD\n"),
    );
    success(case.import("futu"));
    let ledger = case.ledger();
    assert!(ledger.contains("grossPnl: 5"), "{ledger}");
    assert_eq!(
        ledger.matches("grossPnl:").count(),
        1,
        "partial basis is unresolved"
    );
    assert!(ledger.contains("-1.00 XYZ {}"));
    case.put("out.bean", "previous ledger");
    case.put(
        "rows.csv",
        &format!("{HEADER}2026-02-01,sell,XYZ,1,15,1,0,CNY\n"),
    );
    case.expect_error(case.import("futu"), "inconsistent quote and cost currency");
    case.put(
        "config.yml",
        "mapping_file: trade.yml\ninventory_seed_files: [absent.bean]\n",
    );
    case.expect_error(case.import("futu"), "absent.bean");
}

/// 单文件和批量导入遇到无效数值或溢出时，都不能替换已有账本。
#[test]
fn bad_values_and_overflow_cannot_replace_a_valid_ledger_even_in_batch() {
    let case = Case::new();
    case.put("out.bean", "previous ledger");
    case.put("trade.yml", TRADES);
    case.put("batch.yml","imports:\n  - {provider: futu, source: rows.csv, mapping: trade.yml, output: out.bean, strict: false}\n");
    for (units, msg) in [
        ("12x34", "invalid decimal"),
        ("1e5", "invalid decimal"),
        ("0", "zero quantity"),
        ("79228162514264337593543950335", "arithmetic out of range"),
    ] {
        case.put(
            "rows.csv",
            &format!(
                "{HEADER}2026-02-01,buy,XYZ,1,15,1,0,USD\n2026-02-02,buy,XYZ,{units},15,2,0,USD\n"
            ),
        );
        let out = case.run(&["--batch", "batch.yml", "--strict"]);
        let err = String::from_utf8_lossy(&out.stderr);
        for context in ["task=1/1", "provider=futu", "rows.csv", "line 3"] {
            assert!(err.contains(context), "{err}");
        }
        case.expect_error(out, msg);
    }
}

/// 明确写出的 false 和两位小数要覆盖全局设置，输入引号仍属于数据。
#[test]
fn explicit_false_and_two_override_global_defaults_and_quotes_stay_data() {
    let case = Case::new();
    case.put(
        "global.yml",
        "output: {emit_open_directives: true, decimal_places: 4}\n",
    );
    case.put(
        "config.yml",
        "has_header_row: false\noutput: {emit_open_directives: false, decimal_places: 2}\n",
    );
    case.put(
        "fields.yml",
        "date: col_0\namount: col_1\nextra_fields: {note: col_2}\n",
    );
    case.put(
        "rows.csv",
        "2026-02-01,34.57,\"she said \"\"yes\"\"\nnext\"\n",
    );
    success(case.run(&[
        "-p",
        "alipay",
        "-s",
        "rows.csv",
        "-g",
        "global.yml",
        "-m",
        "fields.yml",
        "-o",
        "out.bean",
        "--strict",
    ]));
    let ledger = case.ledger();
    assert!(!ledger.contains(" open "));
    assert!(ledger.contains("34.57 CNY"), "{ledger}");
    assert!(
        ledger.contains(r#"note: "she said \"yes\"\nnext""#),
        "{ledger}"
    );
}

/// 用合成工作簿检查内嵌映射，并让后一项配置出错，核对整批尚未提交。
#[test]
fn legacy_yinhe_xlsx_batch_uses_embedded_mapping_and_preflights_all_configs() {
    let case = Case::new();
    fs::create_dir_all(case.0.join("assets/config")).unwrap();
    fs::create_dir_all(case.0.join("src/transactions/tmp")).unwrap();
    fs::write(
        case.0.join("data.xlsx"),
        include_bytes!("fixtures/yinhe.xlsx"),
    )
    .unwrap();
    case.put("rows.csv", "day,value\n2026-12-01,20\n");
    case.put("simple.yml", "date: day\namount: value\n");
    case.put("assets/batch.yml",r#"
imports:
  - {provider: alipay, source: ../rows.csv, mapping: ../simple.yml, output: ../out.bean}
  - {provider: yinhe, source: ../data.xlsx, config: config/galaxy.yml, output: ../src/transactions/tmp/galaxy.bean}
"#);
    let config = "assets/config/galaxy.yml";
    let args = ["--batch", "assets/batch.yml", "--strict"];
    let previous = "previous ledger";
    case.put("out.bean", previous);
    case.put(
        config,
        r#"
inventory_seed_files: ["../../src/transactions"]
securities_accounts: {repo_interest_account: "Income:Interest"}
rules:
  - name: "利息归本(季度结息)"
    conditions: [{field: transaction_type, equals: "利息归本"}]
    action:
      repo_interest_account: ""
      tags: [quarterly]
"#,
    );
    success(case.run(&args));
    let ledger = fs::read_to_string(case.0.join("src/transactions/tmp/galaxy.bean")).unwrap();
    assert_eq!(ledger.matches(" * ").count(), 3, "{ledger}");
    for expected in ["#quarterly", "Income:Interest  -3.75 CNY", "grossPnl: 200"] {
        assert!(ledger.contains(expected), "{ledger}");
    }
    assert!(case.ledger().contains("20.00 CNY"));
    case.put("out.bean", previous);
    case.put(config, "rules: [broken");
    case.expect_error(case.run(&args), "task=2/2");
}

/// 全部被忽略也要保留旧账本，避免空结果抹掉上期文件。
#[test]
fn ignoring_every_row_never_truncates_a_ledger() {
    let case = Case::new();
    case.put("rows.csv", "day,payee,amount\n2026-01-01,foo,10\n");
    case.put("map.yml", "date: day\npayee: payee\namount: amount\n");
    case.put("config.yml","mapping_file: map.yml\nrules:\n  - conditions: [{field: payee, equals: foo}]\n    action: {ignore: true}\n");
    case.put("out.bean", "previous ledger");
    case.expect_error(
        case.run(&["-p", "alipay", "-s", "rows.csv", "-o", "out.bean"]),
        "ignored=1",
    );
    case.expect_error(case.import("alipay"), "ignored=1");
}

/// 映射用到的重名列会产生歧义，未引用的重复列只应告警。
#[test]
fn duplicate_headers_only_block_ambiguous_fields() {
    let case = Case::new();
    case.put("rows.csv", "date,note,note,amount\n2026-01-01,a,b,10.00\n");
    case.put("config.yml", "mapping_file: map.yml\n");
    case.put("map.yml", "date: date\namount: amount\n");
    success(case.run(&["-p", "alipay", "-s", "rows.csv", "-o", "out.bean"]));
    assert!(case.ledger().contains("10.00 CNY"));
    success(case.import("alipay"));
    case.put("out.bean", "previous ledger");
    for field in ["payee: note", "extra_fields: {comment: note}"] {
        case.put("map.yml", &format!("date: date\namount: amount\n{field}\n"));
        case.expect_error(case.import("alipay"), "duplicate column 'note'");
    }
}

/// 源业务描述仍供规则匹配，借贷方向由分列金额决定。
#[test]
fn business_type_and_cash_direction_are_independent() {
    let case = Case::new();
    case.put(
        "rows.csv",
        "day,type,plus,minus\n2026-01-01,消费,,25\n2026-01-02,退款,20,\n",
    );
    case.put(
        "map.yml",
        "date: day\ntransaction_type: type\nincome_amount: plus\nexpense_amount: minus\n",
    );
    case.put(
        "config.yml",
        r#"
mapping_file: map.yml
rules:
  - conditions: [{field: transaction_type, equals: 消费}, {field: type, equals: 支出}]
    action: {debit_account: "Expenses:Shopping"}
  - conditions: [{field: transaction_type, equals: 退款}, {field: type, equals: 收入}]
    action: {credit_account: "Income:Refund"}
"#,
    );
    success(case.import("alipay"));
    let ledger = case.ledger();
    assert!(ledger.contains("Expenses:Shopping  25.00 CNY"), "{ledger}");
    assert!(ledger.contains("Income:Refund  -20.00 CNY"), "{ledger}");
}

/// 可选捕获组未出现时，后面的占位符仍沿用原编号。
#[test]
fn unmatched_optional_regex_capture_keeps_the_following_group_number() {
    let case = Case::new();
    case.put("rows.csv", "day,payee,amount\n2026-01-01,foo,10\n");
    case.put("map.yml", "date: day\npayee: payee\namount: amount\n");
    case.put(
        "config.yml",
        r#"
mapping_file: map.yml
rules:
  - conditions: [{field: payee, regex: '^(pre)?(foo)$'}]
    action: {narration: "[{1}][{2}]"}
"#,
    );
    success(case.import("alipay"));
    assert!(case.ledger().contains("[][foo]"));
}

/// 工作表找不到表头时应指向映射问题，不能报告导入成功。
#[test]
fn spreadsheet_without_matching_headers_reports_the_mapping_problem() {
    let case = Case::new();
    fs::write(
        case.0.join("mismatch.xlsx"),
        include_bytes!("fixtures/yinhe.xlsx"),
    )
    .unwrap();
    case.put("fields.yml", "date: statement_date\namount: money\n");
    case.put("out.bean", "previous ledger");
    case.expect_error(
        case.run(&[
            "-p",
            "ccb",
            "-s",
            "mismatch.xlsx",
            "-m",
            "fields.yml",
            "-o",
            "out.bean",
        ]),
        "no matching header",
    );
}

/// 有交易日期的 Total 商户不能被认作汇总行。
#[test]
fn a_merchant_named_total_is_still_a_transaction() {
    let case = Case::new();
    case.put(
        "config.yml",
        "mapping_file: fields.yml\ntabular_options: {flexible: true}",
    );
    case.put("fields.yml", "date: day\namount: value\npayee: shop\n");
    case.put(
        "rows.csv",
        "shop,day,value\nA,2026-01-01,1\n合计商店,2026-01-01,2\nTotal,2026-01-02,3\n合计,,6\n合计金额,\n",
    );
    success(case.import("alipay"));
    let ledger = case.ledger();
    assert_eq!(ledger.matches("Expenses:Unknown").count(), 3);
    assert!(!ledger.contains("  6.00 CNY"));
}

/// 货币最低显示位数不能把微小证券份额显示为零。
#[test]
fn fractional_shares_are_never_rounded_to_zero_by_currency_precision() {
    let case = Case::new();
    case.put(
        "config.yml",
        "mapping_file: trade.yml\noutput: {decimal_places: 2}",
    );
    case.put("trade.yml", TRADES);
    case.put("rows.csv", &format!("{HEADER}2026-02-01,buy,XYZ,0.00005,20000,1,0,USD\n2026-02-02,sell,XYZ,0.00005,40000,2,0,USD\n"));
    success(case.import("futu"));
    let ledger = case.ledger();
    assert_eq!(ledger.matches("0.00005 XYZ").count(), 2);
    assert!(ledger.contains("grossPnl: 1"));
}

/// 第一个任务也不能覆盖后续任务经回退才找到的配置、映射和历史输入。
#[test]
fn batch_reserves_all_effective_inputs_before_first_commit() {
    let case = Case::new();
    case.put("out.bean", "previous ledger");
    case.put("rows.csv", "day,value\n2026-01-01,1\n");
    case.put("fields.yml", "date: day\namount: value\n");
    for (config, output) in [
        ("inventory_seed_files: [out.bean]", "out.bean"),
        ("mapping_file: fields.yml", "fields.yml"),
        ("inventory_seed_files: [missing.bean]", "out.bean"),
    ] {
        case.put("next.yml", config);
        case.put("batch.yml",&format!("imports:\n  - {{provider: alipay, source: rows.csv, mapping: fields.yml, output: {output}}}\n  - {{provider: alipay, source: rows.csv, config: next.yml, output: other.bean}}\n"));
        case.expect_error(
            case.run(&["--batch", "batch.yml"]),
            if config.contains("missing") {
                "missing.bean"
            } else {
                "overlaps input"
            },
        );
        assert_eq!(
            fs::read_to_string(case.0.join("fields.yml")).unwrap(),
            "date: day\namount: value\n"
        );
        assert!(!case.0.join("other.bean").exists());
    }
}

/// 后来任务拼错严格模式字段时，整批应在写出前拒绝。
#[test]
fn typo_in_later_task_cannot_silently_disable_strict_mode() {
    let case = Case::new();
    case.put("out.bean", "previous ledger");
    case.put("rows.csv", "day,value\n2026-01-01,1\n");
    case.put("fields.yml", "date: day\namount: value\n");
    case.put("batch.yml", "imports:\n  - {provider: alipay, source: rows.csv, mapping: fields.yml, output: out.bean}\n  - {provider: alipay, source: rows.csv, mapping: fields.yml, strcit: true}\n");
    case.expect_error(case.run(&["--batch", "batch.yml"]), "strcit");
}

/// 极端序列日期应可控失败，接近午夜的秒数进位必须连同日期处理。
#[test]
fn extreme_dates_and_midnight_carry_do_not_abort_or_shift_trades() {
    let case = Case::new();
    case.put("config.yml", "mapping_file: fields.yml");
    case.put("fields.yml", "date: day\namount: value\n");
    case.put("out.bean", "previous ledger");
    case.put("rows.csv", "day,value\n1e100,1\n");
    case.expect_error(case.import("alipay"), "invalid date");
    case.put("rows.csv", "day,value\n46087.9999999999,1\n");
    success(case.import("alipay"));
    assert!(case.ledger().contains("2026-03-07 *"));
}

/// 末项正则错误和显式配置缺失都要在首次提交前发现。
#[test]
fn invalid_mapping_in_last_task_and_explicit_missing_config_reject_before_commit() {
    let case = Case::new();
    case.put("rows.csv", "day,value\n2026-02-02,1\n");
    case.put("fields.yml", "date: day\namount: value\n");
    case.put("out.bean", "previous ledger");
    case.put(
        "bad.yml",
        "date: day\namount: {column: value, regex_extract: '('}\n",
    );
    case.put("batch.yml","imports:\n  - {provider: alipay, source: rows.csv, mapping: fields.yml, output: out.bean}\n  - {provider: alipay, source: rows.csv, mapping: bad.yml}\n");
    case.expect_error(case.run(&["--batch", "batch.yml"]), "invalid regex_extract");
    case.expect_error(
        case.run(&[
            "-p",
            "alipay",
            "-s",
            "rows.csv",
            "-c",
            "config.yml",
            "-m",
            "fields.yml",
            "-o",
            "out.bean",
        ]),
        "missing --config",
    );
}

/// 已指定成本的买入批次不能重复消耗，坏成本也不能降级成任意匹配。
#[test]
fn priced_seed_cannot_be_spent_twice_or_parse_a_broken_cost_as_fifo() {
    let case = Case::new();
    case.put(
        "rows.csv",
        &format!("{HEADER}2026-02-02,sell,XYZ,2,15,1,0,USD\n"),
    );
    case.put("trade.yml", TRADES);
    case.put(
        "config.yml",
        "mapping_file: trade.yml\ninventory_seed_files: [prior.bean]",
    );
    let buys = "2026-01-01 * \"seed\"\n  Assets:Investments  1 XYZ {10 USD}\n  Assets:Investments  2 XYZ {12 USD, 2026-01-01, \"first, lot\"}\n";
    case.put(
        "prior.bean",
        &format!("{buys}  Assets:Investments -1 XYZ {{12 USD, \"first, lot\"}}\n"),
    );
    success(case.import("futu"));
    assert!(case.ledger().contains("grossPnl: 8"));
    case.put("out.bean", "previous ledger");
    case.put(
        "prior.bean",
        &format!("{buys}  ! Assets:Investments -1 XYZ {{12 USD, invalid}}\n"),
    );
    case.expect_error(case.import("futu"), "invalid cost");
}

const ALIPAY_FLOW: &str = "流水号,时间,名称,备注,收入,支出,账户余额（元）,资金渠道";
const CCB_SIGNED: &str =
    "序号,摘要,币别,钞汇,交易日期,交易金额,账户余额,交易地点/附言,对方账号与户名";

/// 核对旧版资金流水的分列方向，允许省略最后的资金渠道而不放宽其他缺列。
#[test]
fn legacy_alipay_uses_balance_flow_and_only_the_last_channel_is_optional() {
    let case = Case::new();
    case.put(
        "config.yml",
        "skip_header_lines: 24\ntabular_options: {flexible: true}",
    );
    case.put("rows.csv",&format!("导出说明\n{ALIPAY_FLOW}\nA,2026/03/01 08:15,甲,,40.01,,60.02\nB,2026-03-02 12:13:14,乙,购书,,-20.02,40,余额\n说明\n"));
    success(case.import("alipay"));
    let ledger = case.ledger();
    for text in [
        "2026-03-01 *",
        "2026-03-02 *",
        "08:15:00",
        "12:13:14",
        "Assets:Alipay  40.01 CNY",
        "Assets:Alipay  -20.02 CNY",
    ] {
        assert!(ledger.contains(text), "{ledger}");
    }
    case.put("config.yml", "{}");
    success(case.import("alipay"));
    assert_eq!(case.ledger(), ledger);
    case.put("out.bean", "previous ledger");
    for (fields, error) in [
        ("1,-2,10,", "both income and expense"),
        ("1,", "Field count mismatch"),
        (",,10,", "Missing amount"),
    ] {
        case.put(
            "rows.csv",
            &format!("{ALIPAY_FLOW}\nA,2026-01-01,甲,,{fields}\n"),
        );
        case.expect_error(case.import("alipay"), error);
    }
    case.put("rows.csv","交易号,商家订单号,交易创建时间,付款时间,最近修改时间,交易来源地,类型,交易对方,商品名称,金额（元）,收/支,交易状态,服务费（元）,成功退款（元）,备注,资金状态,\n");
    case.expect_error(case.import("alipay"), "成功退款");
}

/// 建行旧表的有符号金额有专门方向约定，显式映射仍应优先。
#[test]
fn legacy_ccb_uses_signed_booked_amount_and_preserves_explicit_mappings() {
    let case = Case::new();
    case.put("config.yml","rules:\n  - conditions: [{field: type, equals: 收入}]\n    action: {credit_account: 'Income:Deposit'}\n");
    let row = "1,存入,人民币,钞,20260301,30.25,40.25,测试,甲";
    case.put(
        "rows.csv",
        &format!("{CCB_SIGNED}\n{row}\n2,消费,人民币,钞,20260302,-5.25,35,,乙\n"),
    );
    success(case.import("ccb"));
    let ledger = case.ledger();
    for text in [
        "Income:Deposit  -30.25 CNY",
        "Assets:CCB  30.25 CNY",
        "Assets:CCB  -5.25 CNY",
        "Expenses:Unknown  5.25 CNY",
    ] {
        assert!(ledger.contains(text), "{ledger}");
    }
    case.put("out.bean", "previous ledger");
    case.put(
        "fields.yml",
        "date: 交易日期\nincome_amount: 收入\nexpense_amount: 支出",
    );
    case.expect_error(
        case.run(&[
            "-p",
            "ccb",
            "-s",
            "rows.csv",
            "-m",
            "fields.yml",
            "-o",
            "out.bean",
            "--strict",
        ]),
        "missing column",
    );
    case.put("rows.csv", &format!("{CCB_SIGNED},收入\n{row},20\n"));
    case.expect_error(case.import("ccb"), "missing column");
    case.put(
        "rows.csv",
        &format!("{CCB_SIGNED}\n{}\n", row.replace("30.25", "0")),
    );
    case.expect_error(case.import("ccb"), "zero");
}

/// 引号内换行要计入物理行号，文件尾错误不能留下半份输出。
#[test]
fn csv_stream_preserves_multiline_positions_and_never_commits_a_bad_tail() {
    let case = Case::new();
    case.put(
        "config.yml",
        "mapping_file: fields.yml\ntabular_options: {encoding: auto}",
    );
    case.put("fields.yml", "date: day\namount: value\npayee: shop");
    let prefix = format!(
        "\u{feff}说明\nday,value,shop\n2026-03-01,20,\"{}\n商店\"\n",
        "甲".repeat(18000)
    );
    case.put("rows.csv", &prefix);
    success(case.import("alipay"));
    assert!(case.ledger().contains("\\n商店"));
    case.put("out.bean", "previous ledger");
    case.put("rows.csv", &format!("{prefix}2026-03-01,invalid,other\n"));
    case.expect_error(case.import("alipay"), "line 5");
    let windows = format!("{prefix}2026-03-01,invalid,other\n").replace('\n', "\r\n");
    case.put("rows.csv", &windows);
    case.expect_error(case.import("alipay"), "line 5");
    // 让回调在第一行就停止，后面的坏金额不应盖过这次主动中止。
    use beancount_importer_rust::{
        error::ImporterError, runtime::reader::tabular::TabularRecordReader,
    };
    let reader = TabularRecordReader::new(Default::default(), 0, true, true);
    let mapping = serde_yaml::from_str("date: day\namount: value").unwrap();
    let mut lines = Vec::new();
    let err = reader
        .visit(&case.0.join("rows.csv"), Some(&mapping), &mut |row| {
            lines.push(row.source_line);
            Err(ImporterError::internal("stop"))
        })
        .unwrap_err();
    assert_eq!(lines, [3]);
    assert_eq!(err.to_string(), "stop");
    let mut raw = prefix.into_bytes();
    raw.push(0xff);
    fs::write(case.0.join("rows.csv"), raw).unwrap();
    case.expect_error(case.import("alipay"), "cannot decode");
}

/// 先放大量 ASCII，再让旧编码多字节字符横跨缓冲边界，检查解码状态衔接。
#[test]
fn late_legacy_character_crosses_buffer_after_ascii_preamble() {
    let case = Case::new();
    case.put(
        "config.yml",
        "mapping_file: fields.yml\ntabular_options: {encoding: auto}",
    );
    case.put("fields.yml", "date: day\namount: value\npayee: shop\nreference: {column: shop, regex_extract: '(商店)$'}");
    let mut bytes = b"day,value,shop\n2026-03-01,3,".to_vec();
    bytes.resize(3 * 8192 - 1, b'a');
    bytes.extend_from_slice(&[0xc9, 0xcc, 0xb5, 0xea, b'\n']);
    fs::write(case.0.join("rows.csv"), bytes).unwrap();
    success(case.import("alipay"));
    assert!(case.ledger().contains("orderId: \"商店\""));
    assert_eq!(case.ledger().matches(" * ").count(), 1);
}

/// 位置列按第一条非空记录定宽，读取失败不能当成正常结束。
#[test]
fn positional_stream_checks_first_nonempty_width_and_fails_on_io_errors() {
    let case = Case::new();
    case.put("config.yml","has_header_row: false\nmapping_file: fields.yml\ntabular_options: {encoding: gbk, flexible: true}");
    case.put("fields.yml", "date: col_0\namount: col_1\npayee: col_2");
    case.put("out.bean", "previous ledger");
    case.put("rows.csv", ",,,\n2026-01-02,4\n");
    case.expect_error(case.import("alipay"), "exceeds row width");
    let mut bytes = b"2026-01-02,4,shop\n".repeat(2400);
    bytes.push(0x81);
    fs::write(case.0.join("rows.csv"), bytes).unwrap();
    case.expect_error(
        case.run(&["-p", "alipay", "-s", "rows.csv", "-o", "out.bean"]),
        "stage=decode",
    );
}

/// 成交时间相同时沿用原始顺序，订单号和规则改写的展示字段不能重排库存。
#[test]
fn same_timestamp_fifo_preserves_input_order_despite_rule_metadata_and_ids() {
    let case = Case::new();
    case.put(
        "trade.yml",
        &format!("{TRADES}extra_fields: {{commissionDate: placed}}\n"),
    );
    case.put("config.yml", "mapping_file: trade.yml\nrules:\n  - conditions: [{field: transaction_type, equals: buy}]\n    action: {metadata: {commissionDate: '20990101'}}\n");
    case.put(
        "rows.csv",
        "day,side,symbol,units,price,id,fee,ccy,placed
2026-06-01 08:00:00,sell,XYZ,1,25,A,0,USD,20260601
2026-06-01 09:00:00,buy,XYZ,1,11,Z,0,USD,20260531
2026-06-01 09:00:00,buy,XYZ,1,17,B,0,USD,20260531
2026-06-01 08:00:00,sell,XYZ,1,30,C,0,USD,20260601\n",
    );
    success(case.import("futu"));
    let ledger = case.ledger();
    let ids: Vec<_> = ledger
        .lines()
        .filter_map(|s| s.trim().strip_prefix("orderId: "))
        .collect();
    assert_eq!(ids, [r#""Z""#, r#""B""#, r#""A""#, r#""C""#]);
    assert!(ledger.contains("grossPnl: 14\n") && ledger.contains("grossPnl: 13\n"));
}

/// 后续交易失败时不应提前打印待核对的持仓告警或部分正文。
#[test]
fn failed_trade_batch_never_publishes_pending_inventory_warnings_or_stdout() {
    let case = Case::new();
    case.put("trade.yml", TRADES);
    case.put(
        "rows.csv",
        &format!("{HEADER}2026-06-01,sell,XYZ,1,15,A,0,USD\n2026-06-02,unknown,XYZ,1,20,B,0,USD\n"),
    );
    let args = ["-p", "futu", "-s", "rows.csv", "-m", "trade.yml"];
    let result = case.run(&[&args[..], &["--strict"]].concat());
    let err = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success() && result.stdout.is_empty());
    assert!(
        err.contains("Cannot determine buy/sell direction") && !err.contains("unmatched="),
        "{err}"
    );
    let result = case.run(&args);
    assert!(result.status.success() && !result.stdout.is_empty());
    assert!(String::from_utf8_lossy(&result.stderr).contains("unmatched=1"));
}

/// 覆盖现金流同键相邻、同键分散和缺键，最后一笔才出现的账户也要进入文件头。
#[test]
fn cash_sort_handles_adjacent_and_separate_ties_missing_keys_and_late_directives() {
    let case = Case::new();
    case.put(
        "map.yml",
        "date: day\namount: value\nreference: id\npayee: name\nsymbol: empty\n",
    );
    case.put(
        "config.yml",
        "mapping_file: map.yml\noutput: {emit_open_directives: true, account_prefix: Test}\n",
    );
    case.put(
        "rows.csv",
        "day,value,id,name,empty
2026-02-02,4,,last,
2026-02-01,5,Z,first,
2026-02-01,6,Z,second,
2026-02-01,1,,missing,
2026-02-01,7,A,early,
2026-02-01,8,Z,third,\n",
    );
    success(case.import("alipay"));
    let ledger = case.ledger();
    assert!(ledger.starts_with("2026-02-01 open Test:"));
    let payees: Vec<_> = ledger
        .lines()
        .filter_map(|line| {
            line.split_once(" * \"")
                .map(|(_, s)| s.split('"').next().unwrap())
        })
        .collect();
    assert_eq!(
        payees,
        ["early", "first", "second", "third", "missing", "last"]
    );
    assert!(!ledger.contains("\n\n\n") && !ledger.ends_with("\n\n"));
}

/// 用带过期范围声明的稀疏工作表检查真实坐标和回调次数。
#[test]
fn sparse_workbook_keeps_physical_coordinates_and_visits_each_row_once() {
    use beancount_importer_rust::{
        error::ImporterError, runtime::reader::tabular::TabularRecordReader,
    };
    let path = Path::new("tests/fixtures/sparse.xlsx");
    // 表头在 B3 到 F3，数据在第 7、12 行。声明范围仍是 A1 到 B1，实际末行延伸到 H。
    for (skip, header, mapping) in [
        (0, true, "date: day\namount: value\npayee: shop"),
        (6, true, "date: day\namount: value\npayee: shop"),
        (
            0,
            true,
            "date: day\namount: value\npayee: shop\nextra_fields: {note: absent}",
        ),
        (
            1,
            false,
            "date: col_0\namount: col_2\npayee: col_4\nextra_fields: {note: col_6}",
        ),
    ] {
        let reader = TabularRecordReader::new(Default::default(), skip, header, true);
        let mapping = serde_yaml::from_str(mapping).unwrap();
        let rows = reader.read_file(path, Some(&mapping)).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].source_line, rows[1].source_line), (7, 12));
        assert_eq!(rows[0].amount.unwrap(), rust_decimal_macros::dec!(30.10));
        assert!(rows[0].payee.is_none());
        assert_eq!(rows[1].payee.as_deref(), Some("shop-12345"));
        if !header {
            assert_eq!(rows[1].get("note"), Some("2"));
        }
        let mut seen = Vec::new();
        let error = reader
            .visit(path, Some(&mapping), &mut |row| {
                seen.push(row.source_line);
                Err(ImporterError::internal("stop"))
            })
            .unwrap_err();
        assert_eq!(error.to_string(), "stop");
        assert_eq!(seen, [7]);
    }
}

/// 先发生的转账也属于本期，截止日不能拖到第一笔证券买卖。
#[test]
fn a_transfer_before_the_first_trade_sets_the_history_cutoff() {
    let case = Case::new();
    case.put(
        "config.yml",
        "mapping_file: map.yml\ninventory_seed_files: [seed.bean]",
    );
    case.put("map.yml", &format!("{TRADES}amount: cash\n"));
    case.put(
        "seed.bean",
        "2026-02-02 * \"overlap\"\n  Assets:Investments  1 XYZ {10 USD}\n",
    );
    case.put(
        "rows.csv",
        "day,side,symbol,units,price,id,fee,ccy,cash
2026-02-03,sell,XYZ,1,15,A,0,USD,15
2026-02-01,银证转入,,,,Z,0,USD,10\n",
    );
    success(case.import("futu"));
    let ledger = case.ledger();
    assert!(ledger.contains("-1.00 XYZ {}") && !ledger.contains("grossPnl:"));
}

/// 从实际账本文本取回指定数字，让验证覆盖写出精度。
fn ledger_number(ledger: &str, key: &str) -> rust_decimal::Decimal {
    let raw = ledger
        .lines()
        .find_map(|s| s.trim().strip_prefix(key))
        .unwrap();
    rust_decimal::Decimal::from_str_exact(raw).unwrap()
}

const SPLIT_MAP: &str = "date: day\ntransaction_type: side\nsymbol: symbol\nquantity: units\nunit_price: price\ncurrency: ccy\nextra_fields: {position: after, netPnl: display}\n";
const SPLIT_HEADER: &str = "day,side,symbol,units,price,ccy,after,display\n";
/// 为多期回放配置同一套分拆字段，便于只改变各期输入。
fn split_case(seed: &str) -> Case {
    let c = Case::new();
    c.put("out.bean", "previous ledger");
    c.put("seed.bean", seed);
    c.put("map.yml", SPLIT_MAP);
    c.put(
        "config.yml",
        "mapping_file: map.yml\ninventory_seed_files: [seed.bean]\n",
    );
    c
}

/// 跨三次导入核对分拆总成本，注入的展示值不得改变库存。
#[test]
fn phase4_split_basis_survives_three_imports_and_display_injection() {
    let c = split_case("");
    c.put(
        "rows.csv",
        &format!("{SPLIT_HEADER}2026-01-01,buy,XYZ,2,10,USD,,\n2026-01-02,buy,XYZ,1,16,USD,,\n"),
    );
    success(c.import("futu"));
    let buys = c.ledger();
    c.put("seed.bean", &buys);
    c.put(
        "rows.csv",
        &format!("{SPLIT_HEADER}2026-02-01,份额分拆,XYZ,-3,0,USD,6,-999\n"),
    );
    success(c.import("futu"));
    let split = c.ledger();
    assert!(
        !split.contains("netPnl:") && !split.contains("grossPnl:") && !split.contains("999"),
        "{split}"
    );
    assert!(
        split.contains("-2.00 XYZ {10 USD, 2026-01-01}")
            && split.contains("-1.00 XYZ {16 USD, 2026-01-02}")
    );
    c.put("seed.bean", &format!("{buys}\n{split}"));
    c.put(
        "rows.csv",
        &format!("{SPLIT_HEADER}2026-03-01,sell,XYZ,6,10,USD,,\n2026-03-02,sell,XYZ,1,10,USD,,\n"),
    );
    let result = c.import("futu");
    assert_eq!(
        String::from_utf8_lossy(&result.stderr)
            .matches("unmatched=1")
            .count(),
        1
    );
    success(result);
    let ledger = c.ledger();
    assert_eq!(ledger.matches("grossPnl:").count(), 1);
    assert!(ledger.contains("feeTotal: 0\n") && !ledger.contains("feeTotal: -0"));
    assert!(
        ledger_number(&ledger, "grossPnl: ") == rust_decimal::Decimal::from(24)
            && ledger.contains("-1.00 XYZ {}"),
        "{ledger}"
    );
}

const BASIS: &str = "2026-01-01 * \"buy\"\n  Assets:Investments  1 XYZ {10 USD}\n";

/// 即便展示字段给出成本，也不能替代缺少的新份额数量。
#[test]
fn phase4_split_refuses_missing_quantity_even_with_display_cost() {
    let c = split_case(BASIS);
    for new in ["", "0", "-2", "invalid"] {
        c.put(
            "rows.csv",
            &format!("{SPLIT_HEADER}2026-02-01,分拆,XYZ,1,0,USD,{new},10\n"),
        );
        c.expect_error(c.import("futu"), "line 2");
    }
}

/// 分拆不得凭空补足旧持仓，也不能把不同币种的成本相加。
#[test]
fn phase4_split_cannot_mint_missing_inventory_or_mix_currencies() {
    let c = split_case(BASIS);
    for (qty, ccy, reason) in [
        ("2", "USD", "incomplete split basis"),
        ("1", "CNY", "split cost currency"),
    ] {
        c.put(
            "rows.csv",
            &format!("{SPLIT_HEADER}2026-02-01,分拆,XYZ,{qty},0,{ccy},2,10\n"),
        );
        let result = c.import("futu");
        let err = String::from_utf8_lossy(&result.stderr);
        assert!(
            err.contains("stage=inventory") && err.contains("line 2"),
            "{err}"
        );
        c.expect_error(result, reason);
    }
    c.put(
        "config.yml",
        "mapping_file: map.yml\noutput: {booking_method: LIFO}\n",
    );
    c.expect_error(c.import("futu"), "FIFO");
}

/// 声明总成本是核对条件，即使写的是零也不能跳过比较。
#[test]
fn phase4_declared_split_basis_is_a_check_including_zero() {
    let c = split_case(BASIS);
    c.put(
        "map.yml",
        &format!("{SPLIT_MAP}split_new_quantity: new\nsplit_total_cost: basis\n"),
    );
    for (new, total, msg) in [
        ("2", "0", "split cost mismatch"),
        ("2", "-10", "negative split"),
        ("3", "10", "conflict"),
        ("2", "11", "split cost mismatch"),
    ] {
        c.put(
            "rows.csv",
            &format!(
                "{},new,basis\n2026-02-01,分拆,XYZ,1,0,USD,2,n/a,{new},{total}\n",
                SPLIT_HEADER.trim()
            ),
        );
        c.expect_error(c.import("futu"), msg);
    }
    c.put(
        "rows.csv",
        &format!(
            "{},new,basis\n2026-02-01,分拆,XYZ,1,0,USD,2,n/a,2.0,10.00\n",
            SPLIT_HEADER.trim()
        ),
    );
    success(c.import("futu"));
    assert!(c.ledger().contains("2.00 XYZ {5 USD}"));
    c.put("seed.bean", &BASIS.replace("10 USD", "0 USD"));
    c.put(
        "rows.csv",
        &format!(
            "{},new,basis\n2026-02-01,分拆,XYZ,1,0,USD,,n/a,2,0\n2026-02-02,sell,XYZ,2,3,USD,,,,\n",
            SPLIT_HEADER.trim()
        ),
    );
    success(c.import("futu"));
    assert!(c.ledger().contains("grossPnl: 6\n"));
}

/// 分摊循环小数后再从账本回读，检查每一位成本均被保留。
#[test]
fn phase4_recurring_split_price_conserves_every_decimal_on_replay() {
    use rust_decimal::Decimal;
    let seed = BASIS.replace("10 USD", "1 USD");
    let c = split_case(&seed);
    c.put(
        "rows.csv",
        &format!("{SPLIT_HEADER}2026-02-01,分拆,XYZ,1,0,USD,3,\n"),
    );
    success(c.import("futu"));
    let split = c.ledger();
    let (mut units, mut basis) = (Decimal::ZERO, Decimal::ZERO);
    for line in split.lines().filter(|line| line.contains(" XYZ {")) {
        let parts = line.split_whitespace().collect::<Vec<_>>();
        let n = Decimal::from_str_exact(parts[1]).unwrap();
        if n > Decimal::ZERO {
            units += n;
            basis += n * Decimal::from_str_exact(parts[3].trim_start_matches('{')).unwrap();
        }
    }
    assert_eq!((units, basis), (Decimal::from(3), Decimal::ONE));
    c.put("seed.bean", &format!("{seed}\n{split}"));
    c.put(
        "rows.csv",
        &format!("{SPLIT_HEADER}2026-03-01,sell,XYZ,3,1,USD,,\n"),
    );
    success(c.import("futu"));
    let ledger = c.ledger();
    assert_eq!(ledger_number(&ledger, "netPnl: "), Decimal::TWO);
}

/// 卖出未完全结算时不应保留规则伪造的损益。
#[test]
fn phase4_unresolved_sale_does_not_publish_forged_financial_metadata() {
    let c = split_case("");
    c.put("config.yml","mapping_file: map.yml\nrules:\n  - conditions: [{field: transaction_type, equals: sell}]\n    action: {metadata: {fee: '999', tax: '999', symbol: FAKE, gross_pnl: '999', fee_total: '999', netPnl: '999'}}\n");
    c.put(
        "rows.csv",
        &format!("{SPLIT_HEADER}2026-02-01,sell,XYZ,2,10,USD,,777\n"),
    );
    success(c.import("futu"));
    let ledger = c.ledger();
    assert!(
        ledger.contains("symbol: \"XYZ\"")
            && !ledger.contains("999")
            && !ledger.contains("777")
            && !ledger.contains("Pnl:"),
        "{ledger}"
    );
}

/// 显式零费用必须保留，不能靠账户名称猜它是否存在。
#[test]
fn phase4_explicit_zero_fees_are_not_missing_and_fee_account_is_not_evidence() {
    let c = split_case(BASIS);
    c.put("map.yml", &format!("{TRADES}amount: cash\n"));
    for (fee, account, total, net) in [
        ("0", "Expenses:Broker", "0", "5"),
        ("", "Assets:Broker", "1", "4"),
    ] {
        c.put("config.yml",&format!("mapping_file: map.yml\ninventory_seed_files: [seed.bean]\nsecurities_accounts: {{fee_account: {account}}}\n"));
        c.put(
            "rows.csv",
            &format!(
                "{},cash\n2026-02-01,sell,XYZ,1,15,A,{fee},USD,14\n",
                HEADER.trim()
            ),
        );
        success(c.import("futu"));
        let ledger = c.ledger();
        assert!(
            ledger.contains(&format!("feeTotal: {total}\n"))
                && ledger.contains(&format!("netPnl: {net}\n")),
            "{ledger}"
        );
    }
}

/// 同一行的别名同值可以合并，冲突要能定位到原行。
#[test]
fn phase4_aliases_agree_or_fail_at_the_source_line() {
    let c = split_case("");
    c.put("config.yml", "mapping_file: map.yml\n");
    for extra in [
        "method: a, payment_method: b",
        "a: method, b: method",
        "order_id: a, 订单号: b",
    ] {
        c.put(
            "map.yml",
            &format!("date: day\namount: value\nextra_fields: {{{extra}}}\n"),
        );
        c.put(
            "rows.csv",
            "day,value,a,b\n2026-01-01,1,A,A\n2026-01-02,2,B,C\n",
        );
        let out = c.import("alipay");
        assert!(String::from_utf8_lossy(&out.stderr).contains("line 3"));
        c.expect_error(out, "conflict");
    }
    c.put("rows.csv", "day,value,a,b\n2026-01-01,1,A,A\n");
    success(c.import("alipay"));
    assert_eq!(c.ledger().matches("orderId:").count(), 1);
}

/// 单条规则中的展示别名冲突要在整批配置预检阶段发现。
#[test]
fn phase4_rule_alias_conflict_is_caught_before_batch_writes() {
    let c = split_case("");
    c.put("map.yml", "date: day\namount: value\n");
    c.put("rows.csv", "day,value\n2026-02-01,1\n");
    c.put("bad.yml","rules:\n  - conditions: [{field: amount, equals: '1'}]\n    action: {metadata: {method: A, payment_method: B}}\n");
    c.put("batch.yml","imports:\n  - {provider: alipay, source: rows.csv, output: out.bean}\n  - {provider: alipay, source: rows.csv, config: bad.yml, mapping: map.yml}\n");
    c.expect_error(c.run(&["--batch", "batch.yml", "--strict"]), "conflict");
}

/// 加前缀写出的持仓在下一期仍应能按相同账户匹配。
#[test]
fn phase4_inventory_replay_respects_output_account_prefix() {
    let c = split_case("");
    c.put("config.yml","mapping_file: map.yml\ninventory_seed_files: [seed.bean]\noutput: {account_prefix: Test}\n");
    c.put(
        "rows.csv",
        &format!("{SPLIT_HEADER}2026-01-01,buy,XYZ,1,10,USD,,\n"),
    );
    success(c.import("futu"));
    c.put("seed.bean", &c.ledger());
    c.put(
        "rows.csv",
        &format!("{SPLIT_HEADER}2026-02-01,sell,XYZ,1,15,USD,,\n"),
    );
    success(c.import("futu"));
    assert_eq!(
        ledger_number(&c.ledger(), "grossPnl: "),
        rust_decimal::Decimal::from(5)
    );
}

/// 分红费用溢出或持仓扣减丢失精度都必须显式失败。
#[test]
fn phase4_extreme_income_fees_and_lossy_lot_debits_are_errors() {
    let c = split_case("");
    c.put("map.yml", &format!("{TRADES}amount: cash\ntax: tax\n"));
    let max = rust_decimal::Decimal::MAX;
    c.put(
        "rows.csv",
        &format!(
            "{},cash,tax\n2026-01-01,dividend,XYZ,1,0,A,{max},USD,5,1\n",
            HEADER.trim()
        ),
    );
    c.expect_error(c.import("futu"), "line 2");
    c.put("seed.bean", &BASIS.replace("1 XYZ", &format!("{max} XYZ")));
    c.put(
        "rows.csv",
        &format!(
            "{},cash,tax\n2026-02-01,sell,XYZ,0.1,10,A,0,USD,1,0\n",
            HEADER.trim()
        ),
    );
    c.expect_error(c.import("futu"), "inventory");
}

/// 区分回购和购回用语，空白方向只有非零现金才能辅助判断。
#[test]
fn repo_maturity_is_not_a_conflicting_side_and_empty_direction_needs_cash() {
    let c = split_case("");
    c.put("rows.csv",&format!("{SPLIT_HEADER}2026-02-01,逆回购,204001,1,0,CNY,,\n2026-02-02,逆回购购回,204001,1,0,CNY,,\n"));
    success(c.import("futu"));
    assert!(
        c.ledger()
            .contains("-1.00 SEC_204001 {100 CNY, 2026-02-01}")
    );
    c.put("out.bean", "previous ledger");
    for (side, qty) in [("", 1), ("buy/sell", 1), ("unknown", 0)] {
        c.put(
            "rows.csv",
            &format!("{SPLIT_HEADER}2026-02-01,{side},XYZ,{qty},15,USD,,\n"),
        );
        c.expect_error(c.import("futu"), "Cannot determine");
    }
    c.put(
        "map.yml",
        &SPLIT_MAP.replace("position: after, netPnl: display", "type: display"),
    );
    c.put(
        "rows.csv",
        &format!("{SPLIT_HEADER}2026-02-01,,XYZ,1,15,USD,,sell\n"),
    );
    c.expect_error(c.import("futu"), "Cannot determine");
}

/// 委托日或成交时刻互相矛盾时必须在排序和扣库存之前拒绝。
#[test]
fn conflicting_trade_time_and_date_aliases_fail_before_fifo() {
    let c = split_case("");
    for extra in [
        "commission_date: placed, entrustDate: other",
        "payTime: time",
    ] {
        c.put("map.yml", &format!("{TRADES}extra_fields: {{{extra}}}\n"));
        c.put("rows.csv",&format!("{},placed,other,time\n2026-01-01 09:00:00,buy,XYZ,1,10,A,0,USD,20260101,20260102,08:00:00\n",HEADER.trim()));
        c.expect_error(c.import("futu"), "conflict");
    }
}

/// 规则改写和空扩展格不能改变源参考号的排序作用。
#[test]
fn source_order_survives_cash_display_overrides_and_blank_extra_cells() {
    let c = split_case("");
    c.put(
        "map.yml",
        "date: day\namount: value\nreference: id\npayee: name\nextra_fields: {method: channel}\n",
    );
    c.put("config.yml","mapping_file: map.yml\nrules:\n  - conditions: [{field: payee, equals: Last}]\n    action: {metadata: {orderId: '0', commissionDate: '20250101'}}\n");
    c.put("rows.csv","day,value,id,name,method,channel\n2026-02-01,1,Z,Last,hidden,\n2026-02-01,2,A,First,,card\n");
    success(c.import("alipay"));
    let ledger = c.ledger();
    assert!(ledger.find("First").unwrap() < ledger.find("Last").unwrap());
    assert!(!ledger.contains("hidden") && ledger.contains("orderId: \"0\""));
}

/// 即使输入文件打不开，公共读取器也应先指出非法配置。
#[test]
fn public_reader_checks_delimiter_and_mapping_before_opening_source() {
    use beancount_importer_rust::{
        model::config::tabular_options::TabularOptions,
        runtime::reader::tabular::TabularRecordReader,
    };
    let options = TabularOptions {
        delimiter: '，',
        ..Default::default()
    };
    for (opts, map, reason) in [
        (options, "amount: value", "delimiter"),
        (
            Default::default(),
            "amount: {column: value, regex_extract: '['}",
            "regex_extract",
        ),
    ] {
        let reader = TabularRecordReader::new(opts, 0, true, true);
        let mapping = serde_yaml::from_str(map).unwrap();
        let err = reader
            .read_file(Path::new("does-not-exist.csv"), Some(&mapping))
            .unwrap_err();
        assert!(err.to_string().contains(reason), "{err}");
    }
}

/// 分数份额和历史输入失败的边界场景不能破坏旧账本。
#[test]
fn split_fractions_and_failed_seed_validation_never_replace_output() {
    let c = split_case(&BASIS.replace("1 XYZ", "0.75 XYZ"));
    c.put(
        "rows.csv",
        &format!(
            "{SPLIT_HEADER}2026-02-01,分拆,XYZ,0.75,0,USD,1.5,\n2026-02-02,sell,XYZ,1.5,9,USD,,\n"
        ),
    );
    success(c.import("futu"));
    assert_eq!(
        ledger_number(&c.ledger(), "grossPnl: "),
        rust_decimal::Decimal::from(6)
    );
    c.put("out.bean", "previous ledger");
    c.put("seed.bean", &BASIS.replace("10 USD", "-1 USD"));
    c.expect_error(c.import("futu"), "invalid cost");
}

/// 公共写出器应先发现尚未补成本的分拆，连文件头也不能提前发出。
#[test]
fn library_writer_rejects_an_unsettled_split_before_any_bytes() {
    use beancount_importer_rust::{
        interface::provider::Provider,
        model::{
            data::raw_record::RawRecord,
            rule::rule_engine::RuleEngine,
            transaction::{FinancialEvent, SplitTerms},
        },
        providers::securities::futu::FutuProvider,
        runtime::writer::beancount_writer::BeancountWriter,
    };
    let mut row = RawRecord {
        date: chrono::NaiveDate::from_ymd_opt(2026, 1, 1),
        transaction_type: Some("分拆".into()),
        symbol: Some("XYZ".into()),
        quantity: Some(1.into()),
        split: Some(Box::new(SplitTerms {
            new_quantity: 2.into(),
            total_cost: None,
        })),
        ..Default::default()
    };
    row.set_extra("netPnl", "999");
    row.set_extra("position", "200");
    let tx = FutuProvider
        .transform(
            row,
            &RuleEngine::new(&[], &Default::default()),
            &Default::default(),
        )
        .unwrap()
        .unwrap();
    assert!(
        matches!(tx.event(),Some(FinancialEvent::Split{terms,..}) if terms.new_quantity==rust_decimal::Decimal::TWO)
    );
    let mut output = Vec::new();
    assert!(
        BeancountWriter::new(Default::default())
            .write(&[tx], &mut output)
            .is_err()
    );
    assert!(output.is_empty());
}

/// 共享预检结果时任务仍要分别确定期初截止日和可用持仓。
#[test]
fn phase5_shared_batch_plans_do_not_share_positions_or_cutoffs() {
    let c = Case::new();
    c.put("trade.yml", TRADES);
    c.put(
        "config.yml",
        "mapping_file: trade.yml\ninventory_seed_files: [seed.bean]\n",
    );
    c.put("seed.bean", BASIS);
    c.put(
        "early.csv",
        &format!("{HEADER}2025-12-01,buy,XYZ,1,4,A,0,USD\n"),
    );
    c.put(
        "late.csv",
        &format!("{HEADER}2026-02-01,sell,XYZ,1,15,B,0,USD\n"),
    );
    c.put(
        "batch.yml",
        "imports:
  - {provider: futu, source: early.csv}
  - {provider: futu, source: late.csv}
  - {provider: futu, source: late.csv}\n",
    );
    let result = c.run(&["--batch", "batch.yml", "--strict"]);
    let ledger = String::from_utf8(result.stdout.clone()).unwrap();
    success(result);
    assert_eq!(ledger.matches("grossPnl: 5\n").count(), 2);
    assert_eq!(ledger.matches("2026-02-01 *").count(), 2);
}

/// 不同配置、映射、全局文件或严格度不得误用同一份读取计划。
#[test]
fn phase5_batch_options_distinguish_config_mapping_global_and_strictness() {
    let c = Case::new();
    c.put("rows.csv", "day,a,b\n2026-01-01,1,2\n");
    c.put("a.yml", "date: day\namount: a\n");
    c.put("b.yml", "date: day\namount: b\n");
    c.put("config.yml", "{}");
    c.put("other.yml", "default: {asset_account: 'Assets:Other'}\n");
    c.put("global.yml", "default: {currency: USD}\n");
    c.put(
        "batch.yml",
        "imports:
  - {provider: alipay, source: rows.csv, mapping: a.yml}
  - {provider: alipay, source: rows.csv, mapping: b.yml}
  - {provider: alipay, source: rows.csv, mapping: a.yml, config: other.yml}
  - {provider: alipay, source: rows.csv, mapping: a.yml, global_config: global.yml}\n",
    );
    let result = c.run(&["--batch", "batch.yml", "--strict"]);
    let ledger = String::from_utf8(result.stdout.clone()).unwrap();
    success(result);
    assert!(
        ledger.contains("2.00 CNY")
            && ledger.contains("Assets:Other")
            && ledger.contains("1.00 USD")
    );
    c.put("out.bean", "previous ledger");
    c.put("rows.csv", "day,a,b\n2026-01-01,1,2\n2026-01-02,bad,3\n");
    c.put(
        "batch.yml",
        "imports:
  - {provider: alipay, source: rows.csv, mapping: a.yml, strict: false}
  - {provider: alipay, source: rows.csv, mapping: a.yml, strict: true, output: out.bean}\n",
    );
    c.expect_error(c.run(&["--batch", "batch.yml"]), "task=2/2");
}

/// 短行不能继承上行尾值，候选列中第一个空值也不应阻止继续查找。
#[test]
fn phase5_csv_reuse_clears_missing_values_and_respects_fallback_priority() {
    let c = Case::new();
    c.put(
        "config.yml",
        "mapping_file: map.yml\ntabular_options: {flexible: true}",
    );
    c.put(
        "map.yml",
        "date: day\namount: value\nextra_fields: {note: note}\n",
    );
    c.put("rows.csv","day,value,payee,counterparty,reference,orderId,currency,Currency,note\n2026-03-01,1,First,ignored,A,ignored,USD,EUR,first-note\n2026-03-02,2,,Second,,B,,HKD,\n2026-03-03,3,,,,,,,,\n");
    success(c.import("alipay"));
    let ledger = c.ledger();
    assert!(!ledger.contains("ignored"));
    for value in [
        "First",
        "Second",
        "orderId: \"A\"",
        "orderId: \"B\"",
        "first-note",
        "  1.00 USD",
        "  2.00 HKD",
        "  3.00 CNY",
    ] {
        assert_eq!(ledger.matches(value).count(), 1, "{value} in {ledger}");
    }
}

/// 正文已经转存时末行仍可能映射失败，标准输出和原文件都须保持完整。
#[test]
fn late_map_failure_after_spill_preserves_stdout_and_previous_file() {
    let case = Case::new();
    case.put(
        "config.yml",
        "mapping_file: map.yml\noutput: {emit_open_directives: true}",
    );
    case.put("map.yml", "date: day\namount: value\nnarration: memo\n");
    case.put("out.bean", "previous ledger");
    let row = format!("2026-02-01,1,{}\n", "甲".repeat(4096));
    case.put(
        "rows.csv",
        &format!("day,value,memo\n{}2026-02-02,bad,end\n", row.repeat(100)),
    );
    let result = case.run(&["-p", "alipay", "-s", "rows.csv", "--strict"]);
    assert!(result.stdout.is_empty());
    case.expect_error(result, "line 102");
    case.expect_error(case.import("alipay"), "line 102");
}

/// 临时目录不可用时小账单仍能在内存处理，大账单失败要保留原文件。
#[cfg(unix)]
#[test]
fn inaccessible_spool_only_blocks_large_tasks_and_never_replaces_a_file() {
    let case = Case::new();
    case.put("config.yml", "mapping_file: map.yml");
    case.put("map.yml", "date: day\namount: value\nnarration: memo\n");
    case.put("out.bean", "previous ledger");
    let run = |output: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_beancount-importer-rust"))
            .args(["-p", "alipay", "-s", "rows.csv", "--strict"])
            .args(output)
            .env("TMPDIR", case.0.join("nonexistent"))
            .current_dir(&case.0)
            .output()
            .unwrap()
    };
    case.put("rows.csv", "day,value,memo\n2026-02-02,1,small\n");
    success(run(&[]));
    case.put(
        "rows.csv",
        &format!("day,value,memo\n2026-02-02,1,{}\n", "x".repeat(1_100_000)),
    );
    for output in [&[][..], &["-o", "out.bean"]] {
        let result = run(output);
        assert!(result.stdout.is_empty());
        case.expect_error(result, "stage=render line=2");
    }
}

/// 比较连续导入与跨四期回放的部分卖出、清仓及超卖，独立复核成本之和与现金净额。
#[test]
fn phase7_partial_sale_and_liquidation_match_continuous_fifo() {
    use rust_decimal::Decimal;
    use rust_decimal_macros::dec;

    let c = split_case("");
    c.put(
        "map.yml",
        &format!("{TRADES}tax: tax\nsplit_new_quantity: new\nsplit_total_cost: basis\n"),
    );
    let header = format!("{},tax,new,basis\n", HEADER.trim());
    let periods = [
        "2026-01-02,buy,XYZ,1,16,B,0.20,USD,0,,\n2026-01-01,buy,XYZ,2,10,A,0.10,USD,0,,\n",
        "2026-02-01,split,XYZ,-3,0,C,0,USD,0,7,36\n",
        "2026-03-01,sell,XYZ,2,8,D,0.25,USD,0.05,,\n",
        "2026-04-01,sell,XYZ,5,9,E,0.35,USD,0.05,,\n",
    ];
    c.put("rows.csv", &format!("{header}{}", periods.concat()));
    success(c.import("futu"));
    let continuous = c.ledger();
    let mut history = String::new();
    let mut ledgers = Vec::new();
    for rows in periods {
        c.put("seed.bean", &history);
        c.put("rows.csv", &format!("{header}{rows}"));
        let result = c.import("futu");
        assert!(!String::from_utf8_lossy(&result.stderr).contains("unmatched="));
        success(result);
        let ledger = c.ledger();
        history.push_str(&ledger);
        history.push('\n');
        ledgers.push(ledger);
    }
    // 分期文件各有指令和分隔空行，只排除这些差异，交易正文仍逐字节核对。
    let body = |s: &str| {
        s.lines()
            .filter(|l| !l.is_empty() && !l.contains(" commodity ") && !l.contains(" open "))
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert_eq!(body(&history), body(&continuous));
    // 36 / 7 leaves six high ticks and one low tick at 27 places.
    // 按最小小数单位把写出的数字转为整数核对，避免用被测的十进制算法验证它自己。
    let low = 5_142_857_142_857_142_857_142_857_142_i128;
    let scale = 10_i128.pow(27);
    let lots = |ledger: &str| {
        ledger
            .lines()
            .filter(|line| line.contains(" XYZ {"))
            .map(|line| {
                let mut parts = line.split_whitespace();
                let units = Decimal::from_str_exact(parts.nth(1).unwrap())
                    .unwrap()
                    .normalize();
                assert_eq!(units.scale(), 0);
                let price =
                    Decimal::from_str_exact(parts.nth(1).unwrap().trim_start_matches('{')).unwrap();
                (
                    units.mantissa(),
                    price.mantissa() * 10_i128.pow(27 - price.scale()),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        lots(&ledgers[1]),
        [(-2, 10 * scale), (-1, 16 * scale), (1, low), (6, low + 1)]
    );
    assert_eq!(lots(&ledgers[2]), [(-1, low), (-1, low + 1)]);
    assert_eq!(lots(&ledgers[3]), [(-5, low + 1)]);
    let sold = low + (low + 1);
    let remaining = 5 * (low + 1);
    assert_eq!(sold + remaining, 36 * scale);
    for (i, proceeds, cost, fee) in [(2, 16, sold, dec!(0.30)), (3, 45, remaining, dec!(0.40))] {
        let ledger = &ledgers[i];
        assert!(ledger.contains("USD, 2026-02-01}"));
        let gross = Decimal::from_i128_with_scale(proceeds * scale - cost, 27);
        assert_eq!(ledger_number(ledger, "grossPnl: "), gross);
        assert_eq!(ledger_number(ledger, "feeTotal: "), fee);
        assert_eq!(ledger_number(ledger, "netPnl: "), gross - fee);
    }
    // 现金净额为 -20.10 -16.20 +15.70 +44.60，已经扣过四笔费用。
    let net: Decimal = continuous
        .lines()
        .filter_map(|l| l.trim().strip_prefix("netPnl: "))
        .map(|n| Decimal::from_str_exact(n).unwrap())
        .sum();
    assert_eq!(net, dec!(24));
    for amount in ["-20.10", "-16.20", "15.70", "44.60"] {
        assert!(continuous.contains(&format!("  {amount} USD")));
    }
    c.put("seed.bean", &history);
    c.put(
        "rows.csv",
        &format!("{header}2026-05-01,sell,XYZ,1,9,F,0,USD,0,,\n"),
    );
    success(c.import("futu"));
    assert!(c.ledger().contains("-1.00 XYZ {}") && !c.ledger().contains("Pnl:"));
}

/// 同名法币和证券要靠成本标记区分，补零后的大数也应能精确回读。
#[test]
fn phase7_replay_distinguishes_costed_ticker_from_cash_and_reads_padded_units() {
    let c = split_case("");
    for (symbol, units) in [("CAD", "2"), ("XYZ", "79228162514264337593543950335")] {
        c.put("seed.bean", "");
        c.put(
            "rows.csv",
            &format!("{SPLIT_HEADER}2026-01-01,buy,{symbol},{units},1,USD,,\n"),
        );
        success(c.import("futu"));
        c.put("seed.bean", &c.ledger());
        c.put(
            "rows.csv",
            &format!("{SPLIT_HEADER}2026-02-01,sell,{symbol},1,2,USD,,\n"),
        );
        success(c.import("futu"));
        assert!(c.ledger().contains("grossPnl: 1\n"), "{symbol}");
    }
}

/// 成本或收益无法完整表示时应报错，不能悄悄抹掉最后一位。
#[test]
fn phase7_unrepresentable_sale_cannot_silently_round_basis_or_gain() {
    let c = split_case(&BASIS.replace("10 USD", "1 USD"));
    for (units, price) in [("0.1", "1"), ("1", "10")] {
        c.put("rows.csv",&format!("{SPLIT_HEADER}2026-02-01,split,XYZ,1,0,USD,3,\n2026-02-02,sell,XYZ,{units},{price},USD,,\n"));
        c.expect_error(c.import("futu"), "precision loss");
    }
}

/// 跨规则允许按顺序改写规范键，计算字段仍由结算结果决定。
#[test]
fn phase7_later_rules_override_aliases_but_cannot_forge_profit() {
    let c = split_case(BASIS);
    c.put("global.yml", "global_rules:\n  - conditions: [{field: transaction_type, equals: sell}]\n    action: {metadata: {payment_method: first, memo: global}}\n");
    c.put("config.yml", r#"mapping_file: map.yml
inventory_seed_files: [seed.bean]
rules:
  - conditions: [{field: transaction_type, equals: sell}]
    priority: 2
    action: {metadata: {method: last, note: final, NET_PNL: '999', grossPNL: '999', FEE_TOTAL: '999', SYMBOL: fake, SOURCE: fake}}
  - conditions: [{field: transaction_type, equals: sell}]
    priority: 1
    action: {metadata: {pay_method: middle, remark: middle}}
"#);
    c.put(
        "rows.csv",
        &format!("{SPLIT_HEADER}2026-02-01,sell,XYZ,1,15,USD,,777\n"),
    );
    success(c.run(&[
        "-p",
        "futu",
        "-s",
        "rows.csv",
        "-g",
        "global.yml",
        "-o",
        "out.bean",
        "--strict",
    ]));
    let ledger = c.ledger();
    for field in [
        "method: \"last\"",
        "note: \"final\"",
        "netPnl: 5\n",
        "grossPnl: 5\n",
        "feeTotal: 0\n",
    ] {
        assert_eq!(ledger.matches(field).count(), 1, "{field}");
    }
    assert!(!ledger.contains("999") && !ledger.contains("777") && !ledger.contains("fake"));
}

/// 诊断只标出出错阶段和物理行，不能重复包装或泄露单元格内容。
#[test]
fn phase7_row_errors_report_one_stage_and_physical_line_without_cell_values() {
    let c = split_case(BASIS);
    for (stage, row, reason) in [
        (
            "map",
            "buy,PRIVATE,1,10,PRIVATE!,,",
            "unrecognized currency",
        ),
        (
            "transform",
            "PRIVATE,PRIVATE,1,10,USD,,",
            "Cannot determine",
        ),
        (
            "inventory",
            "split,PRIVATE,1,0,USD,2,",
            "incomplete split basis",
        ),
        ("pnl", "sell,XYZ,1,12,CNY,,PRIVATE", "inconsistent quote"),
    ] {
        c.put(
            "rows.csv",
            &format!("{SPLIT_HEADER}2026-04-01,buy,ABC,2,15,USD,,\n2026-02-01,{row}\n"),
        );
        let out = c.import("futu");
        let err = String::from_utf8_lossy(&out.stderr);
        let line = err.lines().find(|l| l.starts_with("Error:")).unwrap();
        assert_eq!(line.matches("stage=").count(), 1, "{line}");
        for item in [
            format!("stage={stage}").as_str(),
            "provider=futu",
            "line=3",
            "reason=",
            reason,
        ] {
            assert!(line.contains(item), "{line}");
        }
        assert!(!err.contains("PRIVATE"));
        c.expect_error(out, reason);
    }
}

/// 允许源表同时给出证券全称和用于展示的简称。
#[test]
fn phase7_security_short_name_is_an_explicit_display_override() {
    let c = split_case("");
    c.put(
        "map.yml",
        &format!("{TRADES}security_name: full\nextra_fields: {{security_name: short}}\n"),
    );
    c.put("rows.csv",&format!("{},full,short\n2026-02-01,buy,XYZ,1,10,A,0,USD,First Full,Short\n2026-02-02,buy,XYZ,1,12,B,0,USD,Second Full,\n",HEADER.trim()));
    success(c.import("futu"));
    let ledger = c.ledger();
    assert!(ledger.contains("securityName: \"Short\""));
    assert!(ledger.contains("securityName: \"Second Full\""));
    assert_eq!(ledger.matches("securityName:").count(), 2);
}

/// YAML 中完全重名的键也要检查，不能让反序列化覆盖掉矛盾值。
#[test]
fn phase7_duplicate_yaml_keys_cannot_discard_a_mapping_or_action() {
    let c = split_case("");
    c.put("rows.csv", "day,value,a,b\n2026-02-01,1,A,B\n");
    c.put(
        "map.yml",
        "date: day\namount: value\nextra_fields: {method: a, method: b}\n",
    );
    c.expect_error(c.import("alipay"), "conflict");
    c.put(
        "map.yml",
        "date: day\namount: value\nextra_fields: {method: a, method: a}\n",
    );
    c.put("config.yml","mapping_file: map.yml\nrules:\n  - conditions: [{field: amount, equals: '1'}]\n    action: {metadata: {note: first, note: second}}\n");
    c.expect_error(c.import("alipay"), "conflict");
    c.put("config.yml", "mapping_file: map.yml\n");
    success(c.import("alipay"));
    assert_eq!(c.ledger().matches("method: \"A\"").count(), 1);
}

/// 历史故障和未匹配告警要能按文件序号定位，且不回显持仓细节。
#[test]
fn phase7_seed_failures_and_warnings_are_scoped_and_redacted() {
    let c = split_case(
        "2026-01-01 * \"PRIVATE\"\n  Assets:Test  -23 PRIVATE {}\n  Assets:Test  1 PRIVATE {bad cost}\n",
    );
    c.put(
        "rows.csv",
        &format!("{SPLIT_HEADER}2026-02-01,buy,XYZ,1,2,USD,,\n"),
    );
    let result = c.import("futu");
    let err = String::from_utf8_lossy(&result.stderr);
    for detail in [
        "provider=futu",
        "stage=inventory",
        "seed_index=1",
        "line=3",
        "invalid cost",
    ] {
        assert!(err.contains(detail));
    }
    assert!(!err.contains("PRIVATE") && !err.contains("unmatched="));
    c.expect_error(result, "invalid cost");
    c.put(
        "seed.bean",
        "2026-01-01 * \"PRIVATE\"\n  Assets:Test  -23 PRIVATE {}\n",
    );
    c.put(
        "rows.csv",
        &format!(
            "{SPLIT_HEADER}2026-02-01,sell,PRIVATE,23,2,USD,,\n2026-02-02,unknown,XYZ,1,2,USD,,\n"
        ),
    );
    let result = c.import("futu");
    assert!(!String::from_utf8_lossy(&result.stderr).contains("unmatched="));
    c.expect_error(result, "Cannot determine");
    c.put(
        "rows.csv",
        &format!("{SPLIT_HEADER}2026-02-01,sell,PRIVATE,23,2,USD,,\n"),
    );
    let result = c.import("futu");
    let err = String::from_utf8_lossy(&result.stderr);
    assert_eq!(err.matches("unmatched=").count(), 2);
    assert!(
        err.contains("seed_index=1 line=2")
            && !err.contains("PRIVATE")
            && !err.contains("unmatched=23")
    );
    success(result);
}

/// 普通模式跳过坏行时保留来源标识，避免把单元格内容写进警告。
#[test]
fn phase7_non_strict_mapping_warning_has_provider_without_echoing_the_cell() {
    let c = split_case("");
    c.put(
        "rows.csv",
        &format!("{SPLIT_HEADER}2026-02-01,buy,XYZ,1,2,PRIVATE!,,\n2026-02-02,buy,XYZ,1,2,USD,,\n"),
    );
    let result = c.run(&["-p", "futu", "-s", "rows.csv"]);
    let err = String::from_utf8_lossy(&result.stderr);
    let warning = err.lines().find(|l| l.contains("stage=map")).unwrap();
    assert!(
        warning.contains("provider=futu")
            && warning.contains("line=2")
            && warning.contains("reason=")
    );
    assert!(!err.contains("PRIVATE"));
    success(result);
}
