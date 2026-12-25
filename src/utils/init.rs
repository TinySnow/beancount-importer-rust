//! 应用初始化工具。
//!
//! 当前主要提供日志系统初始化能力。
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

struct Stderr;
impl Log for Stderr {
    fn enabled(&self, meta: &Metadata<'_>) -> bool {
        meta.level() <= log::max_level()
    }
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
    fn flush(&self) {
        let _ = io::stderr().flush();
    }
}

/// CLI initialization only. Do not change a library caller's logging policy.
pub fn init_logger(level: LevelFilter) {
    if log::set_logger(&Stderr).is_ok() {
        log::set_max_level(level);
    }
}
