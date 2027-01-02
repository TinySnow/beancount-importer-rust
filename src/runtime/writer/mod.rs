//! 写出器模块。
//!
//! 将交易写成 Beancount 文本。传给 [`beancount_writer::BeancountWriter`] 的交易
//! 应已按目标顺序排列。写出器会先汇总账户与商品，再依次写指令、交易、过账及元数据。
//!
//! 库接口可以直接写文件、内存或管道。要在失败时保留原账本，请走完整导入流程，
//! 它在运行时另行负责独占创建临时文件和最终替换。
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
//!     NaiveDate::from_ymd_opt(2024, 1, 1).expect("valid date"),
//!     "Lunch",
//! )
//! .with_posting(Posting::new("Expenses:Food").with_amount(Amount::new(dec!(10), "CNY")))
//! .with_posting(Posting::new("Assets:Cash").with_amount(Amount::new(dec!(-10), "CNY")));
//!
//! let writer = BeancountWriter::new(OutputConfig::default());
//! let mut output = Vec::new();
//! writer.write(&[tx], &mut output).expect("write should succeed");
//!
//! let rendered = String::from_utf8(output).expect("valid utf8");
//! assert!(rendered.contains("2024-01-01 * \"Lunch\""));
//! ```

pub mod beancount_writer;
