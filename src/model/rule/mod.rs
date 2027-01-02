//! 规则系统模型。
//!
//! 本模块定义导入规则的核心数据结构与执行组件，涵盖：
//! - 条件表达（[`crate::model::rule::condition::Condition`] 与 [`crate::model::rule::condition_operator::ConditionOperator`]）
//! - 条件组合方式（[`crate::model::rule::match_mode::MatchMode`]）
//! - 规则动作与结果聚合（[`crate::model::rule::rule_action::RuleAction`]、[`crate::model::rule::match_result::MatchResult`]）
//! - 匹配与执行引擎（[`crate::model::rule::matcher::Matcher`]、[`crate::model::rule::rule_engine::RuleEngine`]）
//!
//! 例如先用一条规则按支付方式选择贷方，再用另一条按消费类别选择借方。
//! 每条规则都读取同一份源记录，后一条不会看到上一条改写的摘要或交易对方。
//! 只有命中的动作会累积到结果里。
//!
//! 同一条件的多个字段只需任一命中。不同条件之间再按规则指定的方式组合。
//! 全局规则先执行，供应商规则后执行。终止规则会停止整个序列，忽略标记则决定最后是否输出。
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
//! let provider_rule = Rule {
//!     name: Some("coffee".to_string()),
//!     conditions: vec![Condition {
//!         field: Some("payee".to_string()),
//!         fields: None,
//!         operator: ConditionOperator::Contains("Coffee".to_string()),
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
//! let provider_rules = vec![provider_rule];
//! let global_config = GlobalConfig::default();
//! let engine = RuleEngine::new(&provider_rules, &global_config);
//!
//! let mut record = RawRecord::new();
//! record.payee = Some("Nice Coffee".to_string());
//!
//! let result = engine.match_record(&record);
//! assert_eq!(result.debit_account.as_deref(), Some("Expenses:Food:Coffee"));
//! ```

pub mod condition;
pub mod condition_operator;
pub mod match_mode;
pub mod match_result;
pub mod matcher;
pub mod rule_action;
pub mod rule_def;
pub mod rule_engine;

pub use rule_def::Rule;
