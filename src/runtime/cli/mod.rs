//! 命令行模型模块。
//!
//! 该模块聚合了命令行参数模型与日志级别模型：
//! - [`crate::runtime::cli::args`]：定义 CLI 参数结构 [`crate::runtime::cli::Cli`]
//! - [`crate::runtime::cli::log_level`]：定义日志级别枚举及转换逻辑
//!
//! 设计说明：CLI 属于应用入口能力，因此放在 `runtime` 层，
//! 避免把进程参数解析逻辑放入 `model` 纯领域层。
//! 模型本身只保存参数值。是否显式传入了默认路径，需要在二进制入口查询 clap 的参数来源。
//!
//! # 示例
//! ```rust
//! use beancount_importer_rust::runtime::cli::{log_level::LogLevel, Cli};
//! use clap::Parser;
//! use log::LevelFilter;
//!
//! let cli = Cli::parse_from([
//!     "beancount-importer",
//!     "--provider",
//!     "alipay",
//!     "--source",
//!     "records.csv",
//!     "--verbose",
//! ]);
//!
//! assert_eq!(cli.effective_log_level(), LevelFilter::Debug);
//! assert_eq!(LogLevel::Warn.to_level_filter(), LevelFilter::Warn);
//! ```

pub mod args;
pub mod log_level;

pub use args::Cli;
