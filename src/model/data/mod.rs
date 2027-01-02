//! 原始导入数据模型模块。
//!
//! [`crate::model::data::raw_record`] 保存一行账单在匹配规则前的状态。它还没有借贷账户，一行也未必会入账。
//! 读取阶段保留未提供的值，供应商才能决定哪些缺项可推算、哪些必须报错。
//!
//! # 典型用法
//! ```rust
//! use beancount_importer_rust::model::data::raw_record::RawRecord;
//!
//! let record = RawRecord::new();
//! assert!(record.date.is_none());
//! ```

pub mod raw_record;
