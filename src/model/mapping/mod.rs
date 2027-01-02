//! 字段映射模型模块。
//!
//! 该模块用于描述“源数据列 -> 标准字段”的映射配置，主要包含两层抽象：
//! - [`crate::model::mapping::field_spec::FieldSpec`]：单个字段如何取值（简写列名或详写配置）。
//! - [`crate::model::mapping::field_mapping::FieldMapping`]：完整记录的标准字段映射集合。
//!
//! 映射负责说明“哪一列是什么”，供应商负责“这笔业务如何入账”。
//! 同一列可以同时作为标准字段和扩展字段。例如金额参与计算时要解析为十进制，
//! 如需保留原始书写形式供展示，可另映射到扩展键。
//!
//! # 示例
//! ```rust
//! use beancount_importer_rust::model::mapping::field_mapping::FieldMapping;
//!
//! let yaml = r#"
//! date: "交易日期"
//! amount:
//!   column: "交易金额"
//!   transform: abs
//! "#;
//!
//! let mapping: FieldMapping = serde_yaml::from_str(yaml).unwrap();
//! assert_eq!(
//!     mapping.get_standard_mapping("date").unwrap().column_name(),
//!     "交易日期"
//! );
//! assert_eq!(
//!     mapping.get_standard_mapping("amount").unwrap().transformer(),
//!     Some("abs")
//! );
//! ```

pub mod field_mapping;
pub mod field_spec;
