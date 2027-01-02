//! 接口层模块。
//!
//! `interface` 用于定义系统边界上的抽象契约，而不关心具体供应商实现细节。
//! 当前主要暴露 [`provider`] 模块中的 [`provider::Provider`] trait，
//! 供 `src/providers/` 下的适配器实现。
//!
//! 新增来源时先判断差异在列名还是记账方式。列名不同可改映射，
//! 只有分录含义不同才需要单独的转换方法。注册后查找使用稳定的供应商标识，
//! 账本里的来源名称可另行本地化。
//!
//! # 示例
//! ```rust
//! use beancount_importer_rust::interface::provider::Provider;
//!
//! fn accepts_provider(_provider: &dyn Provider) {}
//! ```

pub mod provider;
