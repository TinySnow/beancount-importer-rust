//! Provider 适配器集合。
//!
//! 该模块聚合所有内置供应商实现：
//! - [`banks`]：银行账单适配器；
//! - [`securities`]：证券账单适配器；
//! - [`third_party`]：第三方支付适配器；
//! - `shared` 负责共用的分录构造、账户选择和展示字段处理。
//!
//! 新增现金流来源时，在所属类别声明适配器并加入该类别的 `all()`，同时补齐配置和映射。
//! 注册名、映射文件名和命令行参数应当一致。展示名可以使用另外的中文名称。

/// 为收支逻辑相同的平台生成独立的公开类型，保留库调用者使用的模块路径。
/// 参数依次为模块名、类型名、中文来源、说明和最后兜底的资产账户。
macro_rules! cashflow_provider {
    ($module:ident, $ty:ident, $display:literal, $description:literal, $asset:literal) => {
        /// 通过同名映射选择列的现金流适配器。
        pub mod $module {
            use crate::{
                error::ImporterResult,
                interface::provider::Provider,
                model::{
                    config::provider::ProviderConfig, data::raw_record::RawRecord,
                    rule::rule_engine::RuleEngine, transaction::Transaction,
                },
                providers::shared::transform_cashflow_record,
            };

            /// 无状态适配器，每次转换都使用调用方传来的规则与账户。
            pub struct $ty;

            impl Provider for $ty {
                /// 用模块名作为稳定的配置和注册标识。
                fn name(&self) -> &'static str {
                    stringify!($module)
                }
                /// 返回写入来源字段的中文名。
                fn display_name(&self) -> &'static str {
                    $display
                }
                /// 提供平台说明供调用者展示。
                fn description(&self) -> &'static str {
                    $description
                }
                /// 将平台的备用资产账户交给共用转换器，规则和配置仍能覆盖它。
                fn transform(
                    &self,
                    record: RawRecord,
                    rules: &RuleEngine,
                    config: &ProviderConfig,
                ) -> ImporterResult<Option<Transaction>> {
                    transform_cashflow_record(self, $asset, record, rules, config)
                }
            }
        }
    };
}

pub mod banks;
pub mod securities;
pub(crate) mod shared;
pub mod third_party;

use std::sync::Arc;

use crate::interface::provider::Provider;

/// 收集所有内置供应商实例。
///
/// 用于初始化全局注册表（`GLOBAL_REGISTRY`）。
pub fn all_providers() -> Vec<Arc<dyn Provider>> {
    let mut providers = banks::all();
    providers.extend(securities::all());
    providers.extend(third_party::all());
    providers
}
