//! 配置模型总入口。
//!
//! 该模块集中声明导入流程使用的配置数据结构，涵盖：
//! - 全局默认配置（[`crate::model::config::global::GlobalConfig`]）
//! - 单供应商配置（[`crate::model::config::provider::ProviderConfig`]）
//! - 通用默认字段分组（[`crate::model::config::defaults::CommonDefaultsConfig`]）
//! - 输出格式配置（[`crate::model::config::output::OutputConfig`]）
//! - 表格解析选项（[`crate::model::config::tabular_options::TabularOptions`]）
//! - 元数据值类型（[`crate::model::config::meta_value::MetaValue`]）
//!
//! 反序列化只把文件读进对应结构。还要将 `default` 里的值展开到运行时字段，
//! 给供应商补齐未设置的账户和币种，再单独合并输出选项。两组规则留到规则引擎处理，
//! 否则全局规则的执行顺序可能被供应商的优先级打乱。
//!
//! # 示例
//! ```rust
//! use beancount_importer_rust::model::config::global::GlobalConfig;
//! use beancount_importer_rust::model::config::provider::ProviderConfig;
//!
//! let global = GlobalConfig::default();
//! let mut provider = ProviderConfig::default();
//!
//! provider.merge_with_global(&global);
//! assert_eq!(provider.default_currency.as_deref(), Some("CNY"));
//! ```

pub mod defaults;
pub mod global;
pub mod meta_value;
pub mod output;
pub mod provider;
pub mod tabular_options;
