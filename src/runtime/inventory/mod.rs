//! 同一账户里先买的证券先卖出，这就是先进先出（FIFO）。一次买入留下的一批份额称为 lot。
//!
//! 例如先买 2 份、每份 10 元，再买 1 份、每份 16 元。卖出 2.5 份时要写两条持仓过账，
//! 第一条用掉 2 份，第二条用掉 0.5 份，总成本为 28 元。剩下的 0.5 份仍按每份 16 元记。
//!
//! 库存按“账户与商品”分开，同一只证券在不同账户的买入不能互相抵销。
//! 每个任务从历史文件重建自己的期初库存，未提供历史文件时仍可匹配当期买入。
//!
//! # 模块结构
//! - [`lot_matcher`]：核心 FIFO lot 匹配算法；
//! - [`lot_apply`]：将匹配结果应用到交易分录；
//! - [`seed`]：从外部 Beancount 文件回放历史库存。

use std::collections::HashMap;

use rust_decimal::Decimal;

use crate::model::account::cost::Cost;
#[cfg(test)]
use crate::model::transaction::Transaction;

mod lot_apply;
mod lot_matcher;
pub(crate) mod seed;

#[cfg(test)]
mod tests;

/// 库存中的单个 lot。
///
/// 一个 lot 表示某次买入后尚未被卖出消费的剩余数量及其成本信息。
#[derive(Debug, Clone)]
pub(super) struct InventoryLot {
    /// 当前 lot 剩余可用数量，为零时等待 FIFO 队首清理。
    pub(super) remaining: Decimal,
    /// 当前 lot 的成本信息，用于后续卖出分录补全成本。
    pub(super) cost: Cost,
}

/// 运行期库存状态。
///
/// `lots` 使用 `(账户, 商品)` 作为键，值为该维度下按时间顺序维护的 lot 列表。
#[derive(Debug, Default)]
pub(crate) struct InventoryState {
    /// 按 `(账户, 商品)` 分组的库存 lot 队列。
    lots: HashMap<(String, String), lot_matcher::Lots>,
    /// 本次调用尚未完全匹配的过账数。流水线逐笔取走，在整份账单转换成功后才告警。
    pub(super) unmatched: usize,
    /// 历史中未完全匹配的过账位置，依次为排序后的文件序号和物理行号，都从 1 开始。
    pub(super) unmatched_seeds: Vec<(usize, usize)>,
}

/// 测试辅助入口：不加载 seed 文件，仅使用当前交易切片推导库存并补全卖出成本。
#[cfg(test)]
pub(crate) fn resolve_inferred_cost_postings(transactions: &mut [Transaction]) {
    let mut inventory = InventoryState::default();
    resolve_inferred_cost_postings_with_inventory(transactions, &mut inventory).unwrap();
}

pub(crate) use lot_apply::resolve_inferred_cost_postings_with_inventory;
#[cfg(test)]
pub(crate) use seed::load_seed_inventory_from_files;
