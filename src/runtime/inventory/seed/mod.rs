//! 通过回放以前写出的账本，还原本次导入之前剩余的买入批次。
//!
//! 同一批文件即使含多个月份，也只处理本期起点之前的交易。重复导入本期时，
//! 上次生成的本期买入不会再次计入期初库存。这里识别的是导入器使用的交易和成本语法子集。
//!
//! - [`loader`]：遍历文件列表、按日期加载 seed 库存；
//! - [`parser`]：解析单个 seed 文件中的交易头与过账行。

pub(crate) mod loader;
pub(crate) mod parser;

#[cfg(test)]
pub(crate) use loader::load_seed_inventory_from_files;
