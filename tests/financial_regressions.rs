//! Exercise the public binary, including its release mappings and filesystem effects.
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

struct Case(PathBuf);
impl Case {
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
    fn put(&self, file: &str, value: &str) {
        fs::write(self.0.join(file), value).unwrap();
    }
    fn ledger(&self) -> String {
        fs::read_to_string(self.0.join("out.bean")).unwrap()
    }
    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_beancount-importer-rust"))
            .args(args)
            .current_dir(&self.0)
            .output()
            .unwrap()
    }
    fn import(&self, provider: &str) -> Output {
        self.run(&[
            "-p", provider, "-s", "rows.csv", "-o", "out.bean", "--strict",
        ])
    }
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
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn success(result: Output) {
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn icbc_debits_the_booked_amount_and_refuses_ambiguous_debits() {
    let case = Case::new();
    // No custom mapping. This exercises the embedded production template.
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
