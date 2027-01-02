//! 应用初始化工具。
//!
//! 日志走标准错误，避免和输出到账本的正文混在一起。方括号里的位置来自 Rust 源码，
//! 排查账单应看消息中的 `line`。只有连接终端时才给日志级别着色。
//!
//! # 示例
//! ```rust,no_run
//! use beancount_importer_rust::utils::init::init_logger;
//! use log::LevelFilter;
//!
//! init_logger(LevelFilter::Info);
//! log::info!("logger initialized");
//! ```

use log::{LevelFilter, Log, Metadata, Record};
use std::io::{self, IsTerminal, Write};

/// 逐条锁定标准错误，避免并发打印时把一条诊断拆开。
struct Stderr;
impl Log for Stderr {
    /// 沿用进程当前的最大日志级别。
    fn enabled(&self, meta: &Metadata<'_>) -> bool {
        meta.level() <= log::max_level()
    }
    /// 输出级别、调用位置和消息。诊断流写入失败不改变交易的导入结果。
    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let mut out = io::stderr().lock();
        let (color, reset) = if out.is_terminal() {
            let color = match record.level() {
                log::Level::Error => "\x1b[1;31m",
                log::Level::Warn => "\x1b[1;33m",
                log::Level::Info => "\x1b[1;32m",
                log::Level::Debug => "\x1b[36m",
                log::Level::Trace => "\x1b[90m",
            };
            (color, "\x1b[0m")
        } else {
            ("", "")
        };
        let _ = writeln!(
            out,
            "{color}{:>5}{reset} [{}:{}] {}",
            record.level(),
            record.file().unwrap_or("?"),
            record.line().unwrap_or_default(),
            record.args()
        );
    }
    /// 尽力刷新诊断流，日志接口没有可供调用方处理的错误返回值。
    fn flush(&self) {
        let _ = io::stderr().flush();
    }
}

/// 只有成功取得全局日志器的初始化权才设置级别，避免覆盖宿主程序已有的日志策略。
pub fn init_logger(level: LevelFilter) {
    if log::set_logger(&Stderr).is_ok() {
        log::set_max_level(level);
    }
}
