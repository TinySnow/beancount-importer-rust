//! 主入口模块
//!
//! 命令行解析和退出码在这里处理。运行时会按单笔或批量设置日志，
//! 库调用者可以直接处理返回的错误，无需结束进程。
//!
//! # 示例
//! ```bash
//! # 基本使用
//! beancount-importer-rust --provider alipay --source statement.csv
//!
//! # 启用详细日志
//! beancount-importer-rust --provider alipay --source statement.csv --verbose
//! ```
//!

use beancount_importer_rust::{app, runtime::cli::Cli};
use clap::{CommandFactory, FromArgMatches, parser::ValueSource};
use std::process::ExitCode;

/// 保留参数来源，以便区分省略配置路径与显式指定同名文件这两种情况。
fn main() -> ExitCode {
    let matches = Cli::command().get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|err| err.exit());
    // 两种情况的路径都可能是 config.yml。只有省略时才能继续尝试分层配置。
    if matches.value_source("config") == Some(ValueSource::CommandLine) && !cli.config.is_file() {
        eprintln!(
            "Error: stage=config missing --config {}",
            cli.config.display()
        );
        return ExitCode::FAILURE;
    }
    match app(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {error}");
            ExitCode::FAILURE
        }
    }
}
