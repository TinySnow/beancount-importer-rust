//! 核心领域模型总入口。
//!
//! 一行账单先按 [`mapping`] 读成 [`data`] 中的源记录，再由 [`rule`] 决定如何分类，
//! 供应商把它变成 [`transaction`] 中的一笔交易。账户、金额、成本和价格组合成交易里的过账。
//!
//! 新增字段时先想清它是否影响记账。仅用于分类和展示的文本可放入扩展字段。
//! 影响方向、金额、顺序或成本的值需要独立字段、映射和校验。若要经过证券排序，
//! 还要同步检查 `runtime/sorting.rs` 中的保存和还原逻辑。
//!
//! # 子模块概览
//! - [`account`]：金额、成本、价格、过账项等会计基础对象。
//! - [`transaction`]：交易分录模型与构建接口。
//! - [`rule`]：规则定义、条件运算、匹配模式与执行引擎。
//! - [`mapping`]：字段映射模型（原始字段到领域字段的映射规范）。
//! - [`data`]：原始输入记录及中间数据结构。
//! - [`config`]：全局与供应商配置模型。
//!
//! # 设计约束
//! - 该层以“可序列化、可组合、可测试”的纯模型为主，避免运行时副作用。
//! - 运行时编排位于 `runtime` 层，`model` 仅承担数据表达与约束职责。
//!
//! # 示例
//! ```rust
//! use beancount_importer_rust::model::{
//!     account::amount::Amount,
//!     config::global::GlobalConfig,
//!     transaction::Transaction,
//! };
//! use chrono::NaiveDate;
//! use rust_decimal::Decimal;
//!
//! let amount = Amount::new(Decimal::new(12345, 2), "CNY");
//! assert_eq!(amount.currency, "CNY");
//!
//! let tx = Transaction::new(
//!     NaiveDate::from_ymd_opt(2026, 4, 5).unwrap(),
//!     "Doc example",
//! );
//! assert_eq!(tx.flag, '*');
//!
//! let global = GlobalConfig::default();
//! assert_eq!(global.default_currency, "CNY");
//! ```

/// 账户与过账基础模型（金额、成本、价格、过账项）。
pub mod account;
/// 导入流程配置模型（全局、供应商、输出、元数据类型）。
pub mod config;
/// 输入数据与原始记录模型。
pub mod data;
/// 字段映射模型。
pub mod mapping;
/// 规则模型与执行引擎。
pub mod rule;
/// 交易分录模型。
pub mod transaction;
