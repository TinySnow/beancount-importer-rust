//! 银行账单 `Provider` 集合。
//!
//! 本模块集中导出银行类对账单适配器。各子模块均实现
//! [`Provider`] trait，
//! 并复用共享现金流转换逻辑完成 `RawRecord -> Transaction` 映射。
//!
//! # 包含的适配器
//! - [`ccb`]：中国建设银行（CCB）
//! - [`icbc`]：中国工商银行（ICBC）
//! - [`dzccb`]：达州银行（DZCCB）
//!
//! 收支分列时方向取决于哪一列有非零金额，业务摘要仍供规则分类。
//! 工行等同时导出原币与记账币种的账单，应配套使用记账金额和记账币种。
//!
//! # 示例
//! ```rust
//! use beancount_importer_rust::{
//!     interface::provider::Provider,
//!     providers::banks::{ccb::CcbProvider, dzccb::DzccbProvider, icbc::IcbcProvider},
//! };
//!
//! let providers: Vec<Box<dyn Provider>> = vec![
//!     Box::new(CcbProvider),
//!     Box::new(IcbcProvider),
//!     Box::new(DzccbProvider),
//! ];
//!
//! let names: Vec<&str> = providers.iter().map(|provider| provider.name()).collect();
//! assert_eq!(names, vec!["ccb", "icbc", "dzccb"]);
//! ```

cashflow_provider!(
    ccb,
    CcbProvider,
    "建设银行",
    "CCB statement importer",
    "Assets:CCB"
);
cashflow_provider!(
    dzccb,
    DzccbProvider,
    "达州银行",
    "DaZhou City Commercial Bank statement importer",
    "Assets:DZCCB"
);
cashflow_provider!(
    icbc,
    IcbcProvider,
    "工商银行",
    "ICBC statement importer",
    "Assets:ICBC"
);

use std::sync::Arc;

use crate::interface::provider::Provider;

/// 交给全局注册表的银行实例。添加模块后还需在这里列出，命令行才能按名称找到它。
pub fn all() -> Vec<Arc<dyn Provider>> {
    vec![
        Arc::new(ccb::CcbProvider),
        Arc::new(icbc::IcbcProvider),
        Arc::new(dzccb::DzccbProvider),
    ]
}
