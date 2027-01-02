//! 主入口模块
//!
//! 该模块是程序的命令行入口点，负责解析命令行参数并启动导入运行时。
//!
//! # 主要功能
//! - 解析命令行参数
//! - 初始化日志系统
//! - 调用核心应用逻辑
//! - 处理错误并设置退出码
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

fn main() -> ExitCode {
    let matches = Cli::command().get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|err| err.exit());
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
