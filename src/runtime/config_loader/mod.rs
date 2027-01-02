//! 运行时配置加载模块。
//!
//! 该模块负责在运行时加载并组装三类核心配置：
//! - 全局配置（[`GlobalConfig`]）
//! - 供应商配置（[`ProviderConfig`]）
//! - 字段映射（[`FieldMapping`]）
//!
//! 这里把能在读账单之前发现的错误一次前移，包括字段别名冲突、非法正则和不支持的成本方法。
//! 列是否存在取决于实际表头，留给读取器判断。预检结果可供同一批多个任务只读共享。

mod global;
mod inventory;
mod layout;
mod mapping;
mod provider;
pub(super) mod yaml;

use crate::{
    error::{ImporterError, ImporterResult},
    model::{
        config::{global::GlobalConfig, output::OutputConfig, provider::ProviderConfig},
        mapping::field_mapping::FieldMapping,
    },
    runtime::cli::Cli,
};

/// 加载完成后的运行时配置快照。
///
/// 该结构是配置加载阶段的输出，会被后续流水线直接消费。
pub struct LoadedConfig {
    /// 全局配置（共享默认项、全局规则、可选供应商上下文）。
    pub global: GlobalConfig,
    /// 供应商配置（已合并全局默认项，并完成路径归一化）。
    pub provider: ProviderConfig,
    /// 字段映射配置（用于源数据列到标准字段的映射）。
    pub mapping: FieldMapping,
    /// 已校验字符选项并准备好提取正则的读取器。每次打开文件时再绑定实际列号。
    pub reader: super::reader::tabular::TabularRecordReader,
    /// 合并后的最终输出选项，保留供应商显式设置的零值和关闭选项。
    pub output: OutputConfig,
    /// 依次为全局、供应商和映射的实际文件。内存默认值和编译期内嵌表没有路径。
    pub files: [Option<std::path::PathBuf>; 3],
    /// 去重并按规范路径排序的历史清单。告警中的序号与这里的迭代顺序一致。
    pub seeds: std::collections::BTreeSet<std::path::PathBuf>,
}

/// 按约定优先级加载全局/供应商/映射配置。
///
/// 先合并默认账户与输出选项，再校验规则，最后按配置来源解析映射和历史文件。
/// 没有单独的供应商文件时，全局文件所在目录也可能成为相对路径的起点。
/// 仅缺失的默认候选可以继续回退，已选中文件的解析错误会直接返回。
///
/// # 参数
/// - `cli`：命令行参数，包含供应商名、配置路径、输出路径等上下文。
///
/// # 返回值
/// - `Ok(LoadedConfig)`：配置全部解析成功。
/// - `Err(ImporterError)`：任一步骤读取或解析失败。
pub fn load(cli: &Cli) -> ImporterResult<LoadedConfig> {
    let normalized_provider = cli.provider.as_deref().unwrap_or("").to_lowercase();

    // 先加载全局配置，后续配置合并需要它。
    let (global_config, global_config_path) =
        global::load_global_config(cli.global_config.as_deref())?;

    // 再加载供应商配置，并叠加全局默认字段。
    let (mut provider_config, provider_config_path) =
        provider::load_provider_config(&cli.config, &normalized_provider, &global_config)?;
    provider_config.merge_with_global(&global_config);
    let output = provider_config.output.resolve(&global_config.output);
    output.validate()?;
    if let Some(ref currency) = provider_config.default_currency
        && crate::utils::currency::try_normalize(currency).is_none()
    {
        return Err(ImporterError::Config(format!(
            "invalid default.currency '{currency}'"
        )));
    }
    if !provider_config.inventory_seed_files.is_empty()
        && output
            .booking_method
            .as_ref()
            .is_some_and(|s| !s.eq_ignore_ascii_case("FIFO"))
    {
        return Err(ImporterError::Config(
            "inventory_seed_files requires output.booking_method FIFO".into(),
        ));
    }
    // 单条规则内部的别名冲突属于配置错误，即使它最终不会命中任何行也要拦下。
    // 不同规则的覆盖要等知道实际命中顺序后才处理。
    for (index, rule) in global_config
        .global_rules
        .iter()
        .chain(provider_config.rules.iter())
        .enumerate()
    {
        use crate::model::rule::condition_operator::ConditionOperator;
        crate::utils::metadata::rule_metadata(&normalized_provider, &rule.action.metadata)
            .map_err(|e| ImporterError::Config(format!("rule_index={} reason={e}", index + 1)))?;
        if rule.conditions.iter().any(|condition|matches!(&condition.operator,ConditionOperator::Between{min,max} if min > max)) {
            return Err(ImporterError::Config(format!("rule {:?} between requires min <= max",rule.name)));
        }
        if rule.conditions.is_empty()
            || rule
                .conditions
                .iter()
                .any(|c| c.field_names().iter().all(|f| f.trim().is_empty()))
        {
            return Err(ImporterError::Config(format!(
                "rule {:?} requires a condition with field or fields",
                rule.name
            )));
        }
    }

    let mapping_base_path = provider_config_path
        .as_deref()
        .or(global_config_path.as_deref())
        .unwrap_or(cli.config.as_path());

    inventory::resolve_inventory_seed_paths(&mut provider_config, mapping_base_path);
    let (field_mapping, mapping_path, stock) = mapping::load_field_mapping(
        cli.mapping.as_deref(),
        &provider_config,
        &normalized_provider,
        mapping_base_path,
    )?;

    let mut reader = super::reader::tabular::TabularRecordReader::prepare(
        &provider_config,
        cli.strict,
        &field_mapping,
        stock.then(|| normalized_provider.clone()),
    )?;
    reader.provider = Some(normalized_provider);
    let seeds = super::inventory::seed::loader::seed_files(
        &provider_config.inventory_seed_files,
        &provider_config.inventory_seed_exclude_dirs,
    )?;
    Ok(LoadedConfig {
        files: [global_config_path, provider_config_path, mapping_path],
        seeds,
        output,
        global: global_config,
        provider: provider_config,
        mapping: field_mapping,
        reader,
    })
}

#[cfg(test)]
use inventory::resolve_inventory_seed_paths;
#[cfg(test)]
use mapping::embedded_mapping_provider_names;
#[cfg(test)]
use mapping::load_embedded_field_mapping;
#[cfg(test)]
use mapping::load_field_mapping;
#[cfg(test)]
use provider::load_provider_config;

#[cfg(test)]
mod tests;
