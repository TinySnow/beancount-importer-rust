//! 证券账单 Provider 入口模块。
//!
//! 该模块汇总并导出所有券商适配器实现，目前包括：
//! - [`futu`]：富途证券账单导入；
//! - [`yinhe`]：银河证券账单导入。
//!
//! 两家券商共用买卖、转账和分红处理。专有业务术语在各自适配器中转换，
//! 持仓则在运行时按整份账单的成交顺序结算。
//!
//! # 示例
//! ```rust
//! use beancount_importer_rust::{
//!     interface::provider::Provider,
//!     providers::securities::{futu::FutuProvider, yinhe::YinheProvider},
//! };
//!
//! let futu = FutuProvider;
//! let yinhe = YinheProvider;
//!
//! assert_eq!(futu.name(), "futu");
//! assert_eq!(yinhe.name(), "yinhe");
//! ```

/// 富途证券账单 Provider。
pub mod futu;
/// 银河证券账单 Provider。
pub mod yinhe;

use std::sync::Arc;

use crate::interface::provider::Provider;

/// 收集券商实例供注册表按名称查找，实例之间不共享持仓余额。
pub fn all() -> Vec<Arc<dyn Provider>> {
    vec![Arc::new(futu::FutuProvider), Arc::new(yinhe::YinheProvider)]
}
