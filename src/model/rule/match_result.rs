//! 规则命中结果聚合模型。
//!
//! [`MatchResult`] 是规则引擎对单条记录执行后的聚合输出：
//! - 标量字段（账户、摘要、标记等）采用“后命中覆盖先命中”策略
//! - 标签和链接按命中顺序追加，重复项也保留
//! - 元数据采用键覆盖合并（后命中同名键覆盖前值）
//! - `ignore` 为累积布尔位，一旦为 `true` 不再回退
//!
//! # 示例
//! ```rust
//! use beancount_importer_rust::model::rule::{
//!     match_result::MatchResult,
//!     rule_action::RuleAction,
//! };
//!
//! let mut result = MatchResult::default();
//! let action = RuleAction {
//!     debit_account: Some("Expenses:Food".to_string()),
//!     tags: vec!["meal".to_string()],
//!     ..Default::default()
//! };
//!
//! result.apply_action(&action);
//! assert_eq!(result.debit_account.as_deref(), Some("Expenses:Food"));
//! assert_eq!(result.tags, vec!["meal"]);
//! ```

use std::collections::HashMap;

use crate::model::rule::rule_action::RuleAction;

/// 对多条命中规则动作进行聚合后的最终结果。
#[derive(Debug, Default)]
pub struct MatchResult {
    /// 借方账户。
    pub debit_account: Option<String>,
    /// 贷方账户。
    pub credit_account: Option<String>,
    /// 手续费账户。
    pub fee_account: Option<String>,
    /// 已实现损益账户。
    pub pnl_account: Option<String>,
    /// 尾差调整账户。
    pub rounding_account: Option<String>,
    /// 非空时覆盖逆回购及利息归本收入账户。
    pub repo_interest_account: Option<String>,
    /// 交易对手。
    pub payee: Option<String>,
    /// 交易摘要。
    pub narration: Option<String>,
    /// 标签集合（按命中顺序追加）。
    pub tags: Vec<String>,
    /// 链接集合（按命中顺序追加）。
    pub links: Vec<String>,
    /// 交易标记。
    pub flag: Option<char>,
    /// 元数据键值（同名键后值覆盖前值）。
    pub metadata: HashMap<String, String>,
    /// 是否忽略该记录。
    pub ignore: bool,
}

impl MatchResult {
    /// 将一条规则动作合并到当前聚合结果。
    ///
    /// 合并策略：
    /// - `Option<T>` 字段：若动作给出 `Some`，则覆盖当前值。
    /// - `tags` / `links`：直接追加。
    /// - `metadata`：键级覆盖合并。
    /// - `ignore`：逻辑“或”累积。
    ///
    /// # 参数
    /// - `action`：命中的规则动作。
    pub fn apply_action(&mut self, action: &RuleAction) {
        self.apply_action_with_captures(action, &[]);
    }

    /// 将一条规则动作合并到当前聚合结果，支持正则捕获组替换。
    ///
    /// 行为与 [`apply_action`](Self::apply_action) 一致，但在写入标量字符串字段前，
    /// 会将字段值中的 `{1}` / `{2}` / ... 替换为 `captures` 中的对应元素。
    pub fn apply_action_with_captures(&mut self, action: &RuleAction, captures: &[String]) {
        self.apply_fields(action, captures);
        self.metadata.extend(action.metadata.clone());
    }

    /// 合并除元数据之外的动作。公共接口保留原键，导入路径按规则逐条规范化键，
    /// 所以两条路径只共用标量、列表和忽略标记的处理。
    pub(super) fn apply_fields(&mut self, action: &RuleAction, captures: &[String]) {
        for (dest, input) in [
            (&mut self.debit_account, &action.debit_account),
            (&mut self.credit_account, &action.credit_account),
            (&mut self.fee_account, &action.fee_account),
            (&mut self.pnl_account, &action.pnl_account),
            (&mut self.rounding_account, &action.rounding_account),
            (
                &mut self.repo_interest_account,
                &action.repo_interest_account,
            ),
            (&mut self.payee, &action.payee),
            (&mut self.narration, &action.narration),
        ] {
            if let Some(value) = input {
                *dest = Some(substitute_captures(value, captures));
            }
        }
        // 未提供的标记沿用上次命中值。追加项不去重，后续规则也不能撤销已有的忽略决定。
        self.flag = action.flag.or(self.flag);
        self.tags.extend_from_slice(&action.tags);
        self.links.extend_from_slice(&action.links);
        self.ignore |= action.ignore;
    }
}

/// 按从 1 开始的捕获组编号依次替换。未参与匹配的可选组占空位，
/// 超出已有组数的占位符保留原样。这里不处理标签、链接或元数据。
fn substitute_captures(s: &str, captures: &[String]) -> String {
    let mut result = s.to_string();
    for (i, cap) in captures.iter().enumerate() {
        result = result.replace(&format!("{{{}}}", i + 1), cap);
    }
    result
}
