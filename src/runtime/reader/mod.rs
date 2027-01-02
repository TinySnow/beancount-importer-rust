//! 数据读取层入口。
//!
//! [`tabular`] 把 CSV 和工作簿还原成统一的源记录。格式层负责找表头、追踪物理行号，
//! 映射层负责解释单元格。账户选择、规则动作和库存计算都在后面进行。
//!
//! 只想查看全部记录可用 `read_file`。导入大文件可用 `visit` 逐行接收，
//! 但最后一行仍可能报错，外部写入要等整个调用成功后再提交。
//!
//! # 示例
//! ```rust,no_run
//! use std::path::Path;
//!
//! use beancount_importer_rust::{
//!     model::config::tabular_options::TabularOptions,
//!     runtime::reader::tabular::TabularRecordReader,
//! };
//!
//! let reader = TabularRecordReader::new(
//!     TabularOptions::default(),
//!     0,
//!     true,
//!     false,
//! );
//! let _records = reader.read_file(Path::new("statement.csv"), None)?;
//! # Ok::<(), beancount_importer_rust::error::ImporterError>(())
//! ```

pub mod tabular;
