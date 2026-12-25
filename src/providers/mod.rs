//! Provider 适配器集合。
//!
//! 该模块聚合所有内置供应商实现：
//! - [`banks`]：银行账单适配器；
//! - [`securities`]：证券账单适配器；
//! - [`third_party`]：第三方支付适配器；
//! - [`shared`]：跨供应商转换逻辑（内部使用）。

// Keep the public unit structs for library callers. Only the platform data varies.
macro_rules! cashflow_provider {
    ($module:ident, $ty:ident, $display:literal, $description:literal, $asset:literal) => {
        pub mod $module {
            use crate::{
                error::ImporterResult,
                interface::provider::Provider,
                model::{
                    config::provider::ProviderConfig, data::raw_record::RawRecord,
                    rule::rule_engine::RuleEngine, transaction::Transaction,
                },
                providers::shared::{CashflowTransformOptions, transform_cashflow_record},
            };

            pub struct $ty;

            impl Provider for $ty {
                fn name(&self) -> &'static str {
                    stringify!($module)
                }
                fn display_name(&self) -> &'static str {
                    $display
                }
                fn description(&self) -> &'static str {
                    $description
                }
                fn transform(
                    &self,
                    record: RawRecord,
                    rules: &RuleEngine,
                    config: &ProviderConfig,
                ) -> ImporterResult<Option<Transaction>> {
                    transform_cashflow_record(
                        self.name(),
                        self.display_name(),
                        CashflowTransformOptions {
                            default_asset_fallback: $asset,
                        },
                        record,
                        rules,
                        config,
                    )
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
