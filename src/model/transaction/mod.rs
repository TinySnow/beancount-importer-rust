//! 交易模型模块。
//!
//! [`crate::model::transaction::Transaction`] 表示一笔可带多条过账的交易。[`crate::model::transaction::FinancialEvent`] 记录这笔交易
//! 经过源字段校验后的事实，供运行时结算使用。
//!
//! 手工构造分录可以只填写展示和过账信息。内置导入器还记录事件，以区分
//! 普通现金、买卖和需要重分配成本的分拆。序列化交易不会保存这份运行时事件。
//!
//! # 示例
//! ```rust
//! use beancount_importer_rust::model::transaction::Transaction;
//! use chrono::NaiveDate;
//!
//! let tx = Transaction::new(
//!     NaiveDate::from_ymd_opt(2026, 4, 5).unwrap(),
//!     "Sample transaction",
//! );
//!
//! assert_eq!(tx.narration, "Sample transaction");
//! assert_eq!(tx.flag, '*');
//! ```

pub mod entry;

pub use entry::Transaction;
mod event;
pub use event::{FinancialEvent, SplitTerms, TradeDirection};
