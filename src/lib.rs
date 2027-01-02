//! 把银行、支付平台和券商导出的表格转换为 Beancount 复式分录。
//!
//! # 从哪里开始读
//!
//! 1. 需要完整导入时调用 [`app`] 或 [`runtime::run_batch`]。它们会预检路径和配置，
//!    在写出前完成排序、库存匹配和收益计算。批量任务各自维护库存。
//! 2. 想定位某一列为何读错，先看 [`runtime::reader`]。读出的 [`model::data::raw_record::RawRecord`]
//!    保存源行号、原始时序和金额。列映射决定能读到什么，规则决定如何分类。
//! 3. 想看一笔账如何借贷，沿 [`interface::provider::Provider`] 的 `transform` 找到
//!    [`providers`] 中相应实现。转换得到的 [`model::transaction::Transaction`] 还可能需要补成本。
//! 4. 已有结算好的交易时，可直接用 [`runtime::writer`] 渲染。此时由调用方保证顺序。
//!
//! # 修改时常用的约定
//!
//! - 金额和份额用十进制数。缺列、空值和明确填零有不同含义，例如零手续费会阻止差额反推。
//! - 一笔交易可以有多条过账。一条卖出可能消耗多批买入，成本由库存决定。
//!   规则可改摘要和展示字段，不能靠改 `netPnl` 或订单号重算成本、调整成交顺序。
//! - 错误优先保留阶段、源行和原因，避免把原始账单内容带进日志。
//!   正常账本走标准输出或文件，诊断走标准错误。
//!
//! # 使用示例
//! ```rust,no_run
//! use beancount_importer_rust::{app, runtime::cli::Cli};
//! use clap::Parser;
//!
//! // 解析命令行参数
//! let cli = Cli::parse();
//!
//! // 运行导入主流程
//! if let Err(err) = app(cli) {
//!     eprintln!("Error: {err}");
//!     std::process::exit(1);
//! }
//! ```
//!

pub mod error;
pub mod interface;
pub mod model;
pub mod providers;
pub mod utils;

pub mod runtime;

use crate::{error::ImporterResult, runtime::cli::Cli};

/// 运行导入主流程
///
/// 该函数是二进制入口与运行时实现之间的薄封装，
/// 方便在测试中直接调用并保持职责清晰。
///
/// # 参数
/// - `cli`：命令行参数对象，包含配置信息和运行选项
///
/// # 返回值
/// - `Ok(())`：导入流程成功完成
/// - `Err(Error)`：导入流程失败，包含详细错误信息
///
/// # 示例
/// ```rust,no_run
/// use beancount_importer_rust::{app, runtime::cli::Cli};
/// use clap::Parser;
///
/// // 解析命令行参数
/// let cli = Cli::parse();
///
/// // 运行导入主流程
/// match app(cli) {
///     Ok(_) => println!("Import completed successfully"),
///     Err(err) => eprintln!("Import failed: {err}"),
/// }
/// ```
pub fn app(cli: Cli) -> ImporterResult<()> {
    // 调用内部运行时模块的 run 函数执行实际导入流程
    runtime::run(cli)
}
