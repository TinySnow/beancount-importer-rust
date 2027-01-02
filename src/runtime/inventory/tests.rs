//! 从可手工核对的买入批次出发，检查卖出被分成几条过账、分别扣了哪次买入，
//! 以及数量不足时留下什么标记。跨期样本再加入截止日、目录排除和分拆成本。
//! 关键符号：resolves_inferred_sell_into_explicit_fifo_lots、keeps_residual_inferred_posting_when_lots_are_insufficient、resolves_explicit_cost_sell_without_date_into_dated_fifo_lots、keeps_residual_explicit_cost_sell_when_lots_are_insufficient。

use std::fs;

use chrono::NaiveDate;
use rust_decimal_macros::dec;

use crate::model::{
    account::{amount::Amount, cost::Cost, posting::Posting, price::Price},
    transaction::Transaction,
};

use super::{
    load_seed_inventory_from_files, resolve_inferred_cost_postings,
    resolve_inferred_cost_postings_with_inventory,
};

/// 按买入顺序拆开一条卖出，分别核对每批数量与成本。
#[test]
fn resolves_inferred_sell_into_explicit_fifo_lots() {
    let buy_1 = Transaction::new(
        NaiveDate::from_ymd_opt(2025, 12, 23).expect("valid date"),
        "buy lot 1",
    )
    .with_posting(
        Posting::new("Assets:Invest:Broker:Securities")
            .with_amount(Amount::new(dec!(275), "SEC_161226"))
            .with_cost(Cost::new(dec!(1.7987), "CNY")),
    );

    let buy_2 = Transaction::new(
        NaiveDate::from_ymd_opt(2025, 12, 24).expect("valid date"),
        "buy lot 2",
    )
    .with_posting(
        Posting::new("Assets:Invest:Broker:Securities")
            .with_amount(Amount::new(dec!(267), "SEC_161226"))
            .with_cost(Cost::new(dec!(1.8527), "CNY")),
    );

    let sell = Transaction::new(
        NaiveDate::from_ymd_opt(2025, 12, 26).expect("valid date"),
        "sell mixed lots",
    )
    .with_posting(
        Posting::new("Assets:Invest:Broker:Securities")
            .with_amount(Amount::new(dec!(-523), "SEC_161226"))
            .with_inferred_cost()
            .with_price(Price::new(dec!(2.524), "CNY")),
    );

    let mut transactions = vec![buy_1, buy_2, sell];
    resolve_inferred_cost_postings(&mut transactions);

    let sell_tx = &transactions[2];
    let sell_postings = sell_tx
        .postings
        .iter()
        .filter(|posting| posting.account == "Assets:Invest:Broker:Securities")
        .collect::<Vec<_>>();

    assert_eq!(sell_postings.len(), 2);
    assert_eq!(
        sell_postings[0].amount.as_ref().map(|amount| amount.number),
        Some(dec!(-275))
    );
    assert_eq!(
        sell_postings[1].amount.as_ref().map(|amount| amount.number),
        Some(dec!(-248))
    );
    assert!(!sell_postings[0].inferred_cost);
    assert!(!sell_postings[1].inferred_cost);
    assert_eq!(
        sell_postings[0].cost.as_ref().map(|cost| cost.number),
        Some(dec!(1.7987))
    );
    assert_eq!(
        sell_postings[1].cost.as_ref().map(|cost| cost.number),
        Some(dec!(1.8527))
    );
}

/// 不足部分保留空成本，不能用最后一次买价凑数。
#[test]
fn keeps_residual_inferred_posting_when_lots_are_insufficient() {
    let buy = Transaction::new(
        NaiveDate::from_ymd_opt(2025, 12, 23).expect("valid date"),
        "buy",
    )
    .with_posting(
        Posting::new("Assets:Invest:Broker:Securities")
            .with_amount(Amount::new(dec!(100), "SEC_161226"))
            .with_cost(Cost::new(dec!(1.7987), "CNY")),
    );

    let sell = Transaction::new(
        NaiveDate::from_ymd_opt(2025, 12, 24).expect("valid date"),
        "sell more than current file lots",
    )
    .with_posting(
        Posting::new("Assets:Invest:Broker:Securities")
            .with_amount(Amount::new(dec!(-150), "SEC_161226"))
            .with_inferred_cost()
            .with_price(Price::new(dec!(2.1000), "CNY")),
    );

    let mut transactions = vec![buy, sell];
    resolve_inferred_cost_postings(&mut transactions);

    let sell_tx = &transactions[1];
    let sell_postings = sell_tx
        .postings
        .iter()
        .filter(|posting| posting.account == "Assets:Invest:Broker:Securities")
        .collect::<Vec<_>>();

    assert_eq!(sell_postings.len(), 2);
    assert_eq!(
        sell_postings[0].amount.as_ref().map(|amount| amount.number),
        Some(dec!(-100))
    );
    assert_eq!(
        sell_postings[1].amount.as_ref().map(|amount| amount.number),
        Some(dec!(-50))
    );
    assert!(!sell_postings[0].inferred_cost);
    assert!(sell_postings[1].inferred_cost);
}

/// 只指定价格的历史卖出仍按同价批次先后补齐日期。
#[test]
fn resolves_explicit_cost_sell_without_date_into_dated_fifo_lots() {
    let buy_1 = Transaction::new(
        NaiveDate::from_ymd_opt(2026, 1, 14).expect("valid date"),
        "repo buy 1",
    )
    .with_posting(
        Posting::new("Assets:Invest:Broker:Securities")
            .with_amount(Amount::new(dec!(100), "SEC_131810"))
            .with_cost(Cost::new(dec!(100), "CNY")),
    );

    let buy_2 = Transaction::new(
        NaiveDate::from_ymd_opt(2026, 1, 15).expect("valid date"),
        "repo buy 2",
    )
    .with_posting(
        Posting::new("Assets:Invest:Broker:Securities")
            .with_amount(Amount::new(dec!(100), "SEC_131810"))
            .with_cost(Cost::new(dec!(100), "CNY")),
    );

    let sell = Transaction::new(
        NaiveDate::from_ymd_opt(2026, 1, 16).expect("valid date"),
        "repo mature",
    )
    .with_posting(
        Posting::new("Assets:Invest:Broker:Securities")
            .with_amount(Amount::new(dec!(-150), "SEC_131810"))
            .with_cost(Cost::new(dec!(100), "CNY")),
    );

    let mut transactions = vec![buy_1, buy_2, sell];
    resolve_inferred_cost_postings(&mut transactions);

    let sell_tx = &transactions[2];
    let sell_postings = sell_tx
        .postings
        .iter()
        .filter(|posting| posting.account == "Assets:Invest:Broker:Securities")
        .collect::<Vec<_>>();

    assert_eq!(sell_postings.len(), 2);
    assert_eq!(
        sell_postings[0].amount.as_ref().map(|amount| amount.number),
        Some(dec!(-100))
    );
    assert_eq!(
        sell_postings[1].amount.as_ref().map(|amount| amount.number),
        Some(dec!(-50))
    );
    assert_eq!(
        sell_postings[0].cost.as_ref().and_then(|cost| cost.date),
        NaiveDate::from_ymd_opt(2026, 1, 14)
    );
    assert_eq!(
        sell_postings[1].cost.as_ref().and_then(|cost| cost.date),
        NaiveDate::from_ymd_opt(2026, 1, 15)
    );
}

/// 指定成本的余额不足时不借用其他成本。
#[test]
fn keeps_residual_explicit_cost_sell_when_lots_are_insufficient() {
    let buy = Transaction::new(
        NaiveDate::from_ymd_opt(2026, 1, 14).expect("valid date"),
        "repo buy",
    )
    .with_posting(
        Posting::new("Assets:Invest:Broker:Securities")
            .with_amount(Amount::new(dec!(100), "SEC_131810"))
            .with_cost(Cost::new(dec!(100), "CNY")),
    );

    let sell = Transaction::new(
        NaiveDate::from_ymd_opt(2026, 1, 16).expect("valid date"),
        "repo mature oversized",
    )
    .with_posting(
        Posting::new("Assets:Invest:Broker:Securities")
            .with_amount(Amount::new(dec!(-130), "SEC_131810"))
            .with_cost(Cost::new(dec!(100), "CNY")),
    );

    let mut transactions = vec![buy, sell];
    resolve_inferred_cost_postings(&mut transactions);

    let sell_tx = &transactions[1];
    let sell_postings = sell_tx
        .postings
        .iter()
        .filter(|posting| posting.account == "Assets:Invest:Broker:Securities")
        .collect::<Vec<_>>();

    assert_eq!(sell_postings.len(), 2);
    assert_eq!(
        sell_postings[0].amount.as_ref().map(|amount| amount.number),
        Some(dec!(-100))
    );
    assert_eq!(
        sell_postings[1].amount.as_ref().map(|amount| amount.number),
        Some(dec!(-30))
    );
    assert_eq!(
        sell_postings[0].cost.as_ref().and_then(|cost| cost.date),
        NaiveDate::from_ymd_opt(2026, 1, 14)
    );
    assert_eq!(
        sell_postings[1].cost.as_ref().and_then(|cost| cost.date),
        None
    );
}

/// 本期卖出应能消耗上期剩余持仓。
#[test]
fn resolves_sell_with_cross_period_seed_inventory() {
    let mut seed_path = std::env::temp_dir();
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock should be monotonic")
        .as_nanos();
    seed_path.push(format!(
        "beancount-seed-{}-{}.bean",
        std::process::id(),
        unique
    ));

    let seed_content = r#"
2025-12-26 * "seed buy" "seed buy"
  Assets:Invest:Broker:Securities  154 SEC_161226 {1.9469 CNY}
  Assets:Invest:Broker:Cash  -299.8226 CNY
"#;
    fs::write(&seed_path, seed_content).expect("seed file should be writable");

    let mut transactions = vec![
        Transaction::new(
            NaiveDate::from_ymd_opt(2026, 1, 6).expect("valid date"),
            "cross period sell",
        )
        .with_posting(
            Posting::new("Assets:Invest:Broker:Securities")
                .with_amount(Amount::new(dec!(-100), "SEC_161226"))
                .with_inferred_cost()
                .with_price(Price::new(dec!(2.53), "CNY")),
        ),
    ];

    let seed_files = vec![seed_path.to_string_lossy().to_string()];
    // cutoff 取当前批次卖出日期（2026-01-06），seed 买入（2025-12-26）早于截止点，仍应被回放。
    let cutoff = NaiveDate::from_ymd_opt(2026, 1, 6);
    let mut inventory = load_seed_inventory_from_files(&seed_files, &[], cutoff).unwrap();
    resolve_inferred_cost_postings_with_inventory(&mut transactions, &mut inventory).unwrap();

    let sell_postings = transactions[0]
        .postings
        .iter()
        .filter(|posting| posting.account == "Assets:Invest:Broker:Securities")
        .collect::<Vec<_>>();
    assert_eq!(sell_postings.len(), 1);
    assert!(!sell_postings[0].inferred_cost);
    assert_eq!(
        sell_postings[0].cost.as_ref().map(|cost| cost.number),
        Some(dec!(1.9469))
    );
    assert_eq!(
        sell_postings[0].cost.as_ref().and_then(|cost| cost.date),
        NaiveDate::from_ymd_opt(2025, 12, 26)
    );

    let _ = fs::remove_file(seed_path);
}

/// 截止日当天也属于本期，不能从历史里再登记一次。
#[test]
fn skips_seed_transactions_at_or_after_cutoff() {
    let mut seed_path = std::env::temp_dir();
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock should be monotonic")
        .as_nanos();
    seed_path.push(format!(
        "beancount-seed-cutoff-{}-{}.bean",
        std::process::id(),
        unique
    ));

    // 两笔交易：一笔早于截止点，一笔晚于截止点。
    let seed_content = r#"
2026-01-05 * "past buy" "past buy"
  Assets:Invest:Broker:Securities  100 SEC_161226 {1.5 CNY}
  Assets:Invest:Broker:Cash  -150 CNY

2026-01-07 * "future buy" "future buy"
  Assets:Invest:Broker:Securities  200 SEC_161226 {2.0 CNY}
  Assets:Invest:Broker:Cash  -400 CNY
"#;
    fs::write(&seed_path, seed_content).expect("seed file should be writable");

    let cutoff = NaiveDate::from_ymd_opt(2026, 1, 6);
    let seed_files = vec![seed_path.to_string_lossy().to_string()];
    let inventory = load_seed_inventory_from_files(&seed_files, &[], cutoff).unwrap();

    // 只有早于截止点的 lot 被回放，达到或超过截止点的交易被跳过。
    let key = (
        "Assets:Invest:Broker:Securities".to_string(),
        "SEC_161226".to_string(),
    );
    let lots = &inventory.lots[&key].fifo;
    assert_eq!(lots.len(), 1);
    assert_eq!(lots[0].remaining, dec!(100));
    assert_eq!(lots[0].cost.number, dec!(1.5));

    let _ = fs::remove_file(seed_path);
}

/// 分拆用移除批次的成本总和计算新单价。
#[test]
fn assigns_split_new_share_cost_from_removed_lots() {
    let buy = Transaction::new(
        NaiveDate::from_ymd_opt(2026, 1, 14).expect("valid date"),
        "buy before split",
    )
    .with_posting(
        Posting::new("Assets:Invest:Broker:Securities")
            .with_amount(Amount::new(dec!(200), "SEC_159516"))
            .with_cost(Cost::new(dec!(1.771), "CNY")),
    );

    let mut split = Transaction::new(
        NaiveDate::from_ymd_opt(2026, 1, 15).expect("valid date"),
        "ETF share split",
    )
    .with_posting(
        Posting::new("Assets:Invest:Broker:Securities")
            .with_amount(Amount::new(dec!(-200), "SEC_159516"))
            .with_inferred_cost(),
    )
    .with_posting(
        Posting::new("Assets:Invest:Broker:Securities")
            .with_amount(Amount::new(dec!(400), "SEC_159516")),
    );

    use crate::model::transaction::{FinancialEvent, SplitTerms};
    split.event = Some(FinancialEvent::Split {
        old_units: dec!(200),
        terms: SplitTerms {
            new_quantity: dec!(400),
            total_cost: None,
        },
        currency: "CNY".into(),
    });
    let mut transactions = vec![buy, split];
    resolve_inferred_cost_postings(&mut transactions);

    let split_tx = &transactions[1];
    let postings = split_tx
        .postings
        .iter()
        .filter(|posting| posting.account == "Assets:Invest:Broker:Securities")
        .collect::<Vec<_>>();

    // 移除 200 + 新增 400 共两条腿
    assert_eq!(postings.len(), 2);

    // 新份额 400 股，成本 = 200 * 1.771 / 400 = 0.8855
    let new_posting = postings
        .iter()
        .find(|posting| {
            posting
                .amount
                .as_ref()
                .map(|amount| amount.number.is_sign_positive())
                .unwrap_or(false)
        })
        .expect("split should have a positive posting");
    assert_eq!(
        new_posting.amount.as_ref().map(|amount| amount.number),
        Some(dec!(400))
    );
    assert_eq!(
        new_posting.cost.as_ref().map(|cost| cost.number),
        Some(dec!(0.8855))
    );
    assert_eq!(
        new_posting.cost.as_ref().map(|cost| cost.currency.as_str()),
        Some("CNY")
    );
}

/// 历史扫描排除暂存目录，避免重复登记。
#[test]
fn skips_tmp_staging_dir_in_seed_scan() {
    let base = std::env::temp_dir().join(format!(
        "beancount-seed-tmp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock should be monotonic")
            .as_nanos()
    ));
    let month_dir = base.join("2026/07");
    let tmp_dir = base.join("tmp");
    fs::create_dir_all(&month_dir).expect("create month dir");
    fs::create_dir_all(&tmp_dir).expect("create tmp dir");

    let seed_content = r#"
2026-07-23 * "buy" "buy"
  Assets:Invest:Broker:Securities  910 SEC_204001 {100 CNY}
  Assets:Invest:Broker:Cash  -91000 CNY
"#;
    fs::write(month_dir.join("galaxy.bean"), seed_content).expect("write month file");
    fs::write(tmp_dir.join("galaxy.bean"), seed_content).expect("write tmp file");

    let seed_files = vec![base.to_string_lossy().to_string()];
    let inventory =
        load_seed_inventory_from_files(&seed_files, &["tmp".to_string()], None).unwrap();

    let key = (
        "Assets:Invest:Broker:Securities".to_string(),
        "SEC_204001".to_string(),
    );
    let lots = &inventory.lots[&key].fifo;
    // tmp 目录被跳过，只有 month 目录的一份 lot，避免重复注册。
    assert_eq!(lots.len(), 1);
    assert_eq!(lots[0].remaining, dec!(910));

    let _ = fs::remove_dir_all(&base);
}
