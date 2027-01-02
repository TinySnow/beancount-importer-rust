//! 规则执行引擎。
//!
//! [`RuleEngine`] 负责对单条原始记录执行规则匹配并聚合动作结果。
//!
//! 执行顺序与覆盖策略：
//! 1. 全局规则先执行，供应商规则后执行。
//! 2. 同一组内按 `priority` 升序、`specificity` 升序、定义顺序升序执行。
//! 3. 后命中的动作可覆盖先命中的标量字段。
//! 4. 命中 `terminal = true` 的规则后立即停止。
//!
//! # 示例
//! ```rust
//! use beancount_importer_rust::model::{
//!     config::global::GlobalConfig,
//!     data::raw_record::RawRecord,
//!     rule::{
//!         Rule,
//!         condition::Condition,
//!         condition_operator::ConditionOperator,
//!         rule_action::RuleAction,
//!         rule_engine::RuleEngine,
//!     },
//! };
//!
//! let global_rule = Rule {
//!     name: Some("global-coffee".to_string()),
//!     conditions: vec![Condition {
//!         field: Some("payee".to_string()),
//!         fields: None,
//!         operator: ConditionOperator::Contains("coffee".to_string()),
//!     }],
//!     match_mode: Default::default(),
//!     action: RuleAction {
//!         debit_account: Some("Expenses:Food:Coffee".to_string()),
//!         ..Default::default()
//!     },
//!     priority: 0,
//!     terminal: false,
//! };
//!
//! let provider_rule = Rule {
//!     name: Some("provider-coffee".to_string()),
//!     conditions: vec![Condition {
//!         field: Some("payee".to_string()),
//!         fields: None,
//!         operator: ConditionOperator::Contains("coffee".to_string()),
//!     }],
//!     match_mode: Default::default(),
//!     action: RuleAction {
//!         debit_account: Some("Expenses:Coffee:Specialty".to_string()),
//!         ..Default::default()
//!     },
//!     priority: 0,
//!     terminal: false,
//! };
//!
//! let mut config = GlobalConfig::default();
//! config.global_rules.push(global_rule);
//! let provider_rules = vec![provider_rule];
//! let engine = RuleEngine::new(&provider_rules, &config);
//!
//! let mut record = RawRecord::new();
//! record.payee = Some("best coffee".to_string());
//!
//! let result = engine.match_record(&record);
//! assert_eq!(
//!     result.debit_account.as_deref(),
//!     Some("Expenses:Coffee:Specialty")
//! );
//! ```

use crate::model::{
    config::global::GlobalConfig,
    data::raw_record::RawRecord,
    rule::{Rule, match_mode::MatchMode, match_result::MatchResult, matcher::Matcher},
};

use super::condition_operator::ConditionOperator;
use std::collections::HashMap;

/// 每份配置只建立一次候选规则索引。索引只用于排除肯定不会命中的规则，
/// 候选仍须执行完整条件。所有位置都指向同一份已经确定执行顺序的列表。
pub struct RuleEngine<'a> {
    /// 全局规则在前，供应商规则在后，每一组内部独立排序。
    ordered: Vec<&'a Rule>,
    /// 字段名、文本值到规则序号列表的两层索引。
    exact: HashMap<&'a str, HashMap<&'a str, Vec<usize>>>,
    /// 找不到必要等值条件的规则序号，每条记录都要检查。
    general: Vec<usize>,
}

impl<'a> RuleEngine<'a> {
    /// 分组稳定排序，再为每条规则至多选择一个必要的单字段等值条件作为索引。
    ///
    /// 例如“商户为甲且金额大于 10”可按商户筛选。如果改成“或”，商户乙也可能
    /// 仅靠金额命中，就不能这样筛选。只取一个条件还能避免同一规则被应用两次。
    pub fn new(provider_rules: &'a [Rule], global_config: &'a GlobalConfig) -> Self {
        let mut ordered = Vec::new();
        for scope in [global_config.global_rules.as_slice(), provider_rules] {
            let start = ordered.len();
            ordered.extend(scope);
            // 只排序刚放入的这一组。即使供应商的数字优先级更小，也不能越过全局规则。
            ordered[start..].sort_by_key(|r: &&Rule| (r.priority, r.specificity()));
        }
        let mut engine = Self {
            ordered,
            exact: HashMap::new(),
            general: Vec::new(),
        };
        for (i, rule) in engine.ordered.iter().enumerate() {
            let predicate = rule.conditions.iter().find_map(|c| {
                if let ConditionOperator::Equals(value) = &c.operator
                    && (rule.match_mode == MatchMode::And || rule.conditions.len() == 1)
                    && c.fields.is_none()
                {
                    Some((c.field.as_deref()?, value.as_str()))
                } else {
                    None
                }
            });
            if let Some((field, value)) = predicate {
                engine
                    .exact
                    .entry(field)
                    .or_default()
                    .entry(value)
                    .or_default()
                    .push(i);
            } else {
                engine.general.push(i);
            }
        }
        engine
    }

    /// 按顺序合并命中动作，供库调用者查看使用原始元数据键的结果。
    /// 匹配只读源记录，已命中的动作不会改变后续条件看到的值。
    pub fn match_record(&self, record: &RawRecord) -> MatchResult {
        let mut result = MatchResult::default();
        self.for_each_match(record, |rule, captures| {
            result.apply_action_with_captures(&rule.action, captures);
            Ok(())
        })
        .unwrap_or_else(|never: std::convert::Infallible| match never {});
        result
    }

    /// 导入时逐条检查命中动作里的别名，兼容未经过命令行预检的库调用。
    /// 先规范化当前动作，再覆盖之前的键。若先合并所有动作，就无法区分单条冲突和跨规则覆盖。
    pub(crate) fn match_for_import(
        &self,
        record: &RawRecord,
        provider: &str,
    ) -> crate::error::ImporterResult<MatchResult> {
        let mut result = MatchResult::default();
        self.for_each_match::<crate::error::ImporterError>(record, |rule, captures| {
            result.apply_fields(&rule.action, captures);
            if !rule.action.metadata.is_empty() {
                result
                    .metadata
                    .extend(crate::utils::metadata::rule_metadata(
                        provider,
                        &rule.action.metadata,
                    )?);
            }
            Ok(())
        })?;
        Ok(result)
    }

    /// 合并候选并恢复原执行顺序。每次命中把本条规则及其捕获组交给调用方，
    /// 遇到终止规则或处理错误立即停止，全局终止也会拦住后续供应商规则。
    fn for_each_match<E>(
        &self,
        record: &RawRecord,
        mut apply: impl FnMut(&Rule, &[String]) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut candidates = Vec::new();
        for (field, buckets) in &self.exact {
            if let Some(value) = Matcher::field_value(record, field)
                && let Some(matches) = buckets.get(value.as_ref())
            {
                candidates.extend_from_slice(matches);
            }
        }
        let selected = if candidates.is_empty() {
            &self.general
        } else {
            // 哈希桶的遍历顺序不固定，必须和普通规则一起按预排序号还原优先级。
            candidates.extend_from_slice(&self.general);
            candidates.sort_unstable();
            &candidates
        };
        let mut captures = Vec::new();
        for &index in selected {
            let rule = self.ordered[index];
            // 同一规则内按条件顺序追加捕获组，下一条规则从第 1 组重新计数。
            captures.clear();
            let mut matches = |condition: &super::condition::Condition| {
                Matcher::matches_with_captures(condition, record, &mut captures)
            };
            let hit = match rule.match_mode {
                // 空条件列表不能因为 all 对空集合返回真而成为误吞所有交易的规则。
                MatchMode::And => {
                    !rule.conditions.is_empty() && rule.conditions.iter().all(&mut matches)
                }
                MatchMode::Or => rule.conditions.iter().any(matches),
            };
            if hit {
                apply(rule, &captures)?;
                if rule.terminal {
                    break;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use rust_decimal_macros::dec;

    use crate::model::{
        config::global::GlobalConfig,
        data::raw_record::RawRecord,
        rule::{
            Rule, condition::Condition, condition_operator::ConditionOperator,
            rule_action::RuleAction,
        },
    };
    use regex::Regex;

    use super::RuleEngine;

    /// 用完整扫描作为参照，索引优化不能改变覆盖次序、备选条件和终止行为。
    #[test]
    fn index_matches_linear_scan_with_overrides_alternatives_and_terminal_rules() {
        let rules: Vec<Rule> = serde_yaml::from_str(
            r#"
- conditions: [{field: payee, equals: cafe}]
  action: {debit_account: 'Expenses:Cafe', tags: [exact]}
- conditions: [{field: payee, contains: ca}]
  action: {debit_account: 'Expenses:Other', tags: [general]}
- conditions: [{field: payee, equals: cafe}, {field: status, equals: paid}]
  action: {tags: [paid]}
- conditions: [{field: amount, equals: '12'}, {field: status, equals: skip}]
  match_mode: or
  priority: 1
  action: {ignore: true}
  terminal: true
- conditions: [{fields: [payee, status], equals: paid}]
  priority: 2
  action: {tags: [late]}
"#,
        )
        .unwrap();
        let global = GlobalConfig {
            global_rules: vec![rules[0].clone()],
            ..Default::default()
        };
        let engine = RuleEngine::new(&rules, &global);
        let mut linear = RuleEngine::new(&rules, &global);
        linear.exact.clear();
        linear.general = (0..linear.ordered.len()).collect();
        for payee in ["cafe", "cash", "paid", ""] {
            for status in ["paid", "skip", ""] {
                for amount in [dec!(12), dec!(20)] {
                    let row = RawRecord {
                        payee: Some(payee.to_owned()),
                        status: Some(status.to_owned()),
                        amount: Some(amount),
                        ..Default::default()
                    };
                    let actual = engine.match_record(&row);
                    let expected = linear.match_record(&row);
                    assert_eq!(
                        (actual.debit_account, actual.tags, actual.ignore),
                        (expected.debit_account, expected.tags, expected.ignore)
                    );
                }
            }
        }
    }

    /// 全局先执行，供应商后执行并保留最后的单值。
    #[test]
    fn provider_rules_override_global_rules() {
        let global_rule = Rule {
            name: Some("global".to_string()),
            conditions: vec![Condition::new_single(
                "payee",
                ConditionOperator::Contains("coffee".to_string()),
            )],
            match_mode: Default::default(),
            action: RuleAction {
                debit_account: Some("Expenses:Food:Coffee".to_string()),
                ..Default::default()
            },
            priority: 0,
            terminal: false,
        };

        let provider_rule = Rule {
            name: Some("provider".to_string()),
            conditions: vec![Condition::new_single(
                "payee",
                ConditionOperator::Contains("coffee".to_string()),
            )],
            match_mode: Default::default(),
            action: RuleAction {
                debit_account: Some("Expenses:Coffee:Specialty".to_string()),
                ..Default::default()
            },
            priority: 0,
            terminal: false,
        };

        let mut global_config = GlobalConfig::default();
        global_config.global_rules.push(global_rule);
        let provider_rules = [provider_rule];
        let rule_engine = RuleEngine::new(&provider_rules, &global_config);

        let mut record = RawRecord::new();
        record.payee = Some("best coffee".to_string());
        record.amount = Some(dec!(32.5));

        let result = rule_engine.match_record(&record);
        assert_eq!(
            result.debit_account.as_deref(),
            Some("Expenses:Coffee:Specialty")
        );
    }

    /// 验证正则分组能填入动态账户名。
    #[test]
    fn regex_capture_groups_substituted_in_account_fields() {
        let rule = Rule {
            name: Some("fund-product".to_string()),
            conditions: vec![Condition::new_single(
                "item",
                ConditionOperator::Regex(Regex::new(r"蚂蚁财富-(.+)-买入").expect("valid regex")),
            )],
            match_mode: Default::default(),
            action: RuleAction {
                debit_account: Some("Assets:Invest:基金:支付宝:{1}".to_string()),
                credit_account: Some("Assets:Wallet:支付宝:余额".to_string()),
                ..Default::default()
            },
            priority: 0,
            terminal: false,
        };

        let global_config = GlobalConfig::default();
        let provider_rules = [rule];
        let rule_engine = RuleEngine::new(&provider_rules, &global_config);

        let mut record = RawRecord::new();
        record.set_extra("item", "蚂蚁财富-天弘沪深300ETF联接C-买入");

        let result = rule_engine.match_record(&record);
        assert_eq!(
            result.debit_account.as_deref(),
            Some("Assets:Invest:基金:支付宝:天弘沪深300ETF联接C")
        );
        assert_eq!(
            result.credit_account.as_deref(),
            Some("Assets:Wallet:支付宝:余额")
        );
    }
}
