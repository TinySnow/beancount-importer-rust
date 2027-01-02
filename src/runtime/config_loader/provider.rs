//! 查找供应商配置。独立文件和全局文件内的同名配置是候选来源，只选第一处。
//!
use std::path::{Path, PathBuf};

use log::{info, warn};

use crate::{
    error::ImporterResult,
    model::config::{global::GlobalConfig, provider::ProviderConfig},
};

use super::{layout::PROVIDER_CATEGORY_DIRS, yaml::load_yaml_file};

/// 加载供应商配置。
///
/// 顺序：
/// 1. 命令行 `--config` 指定路径；
/// 2. 分层约定路径 `config/{banks|securities|third_party}/{provider}.yml`；
/// 3. 全局配置中的 `providers.{provider}` 子配置；
/// 4. 最终回退到默认值。
pub(super) fn load_provider_config(
    path: &Path,
    provider_name: &str,
    global_config: &GlobalConfig,
) -> ImporterResult<(ProviderConfig, Option<PathBuf>)> {
    let defaults = PROVIDER_CATEGORY_DIRS
        .into_iter()
        .map(|category| PathBuf::from(format!("config/{category}/{provider_name}.yml")));
    for file in std::iter::once(path.to_owned()).chain(defaults) {
        if file.try_exists()? {
            info!(
                "stage=config provider={provider_name} file={}",
                file.display()
            );
            let mut config: ProviderConfig = load_yaml_file(&file, "provider config")?;
            config.normalize_default_group();
            return Ok((config, Some(file)));
        }
    }

    // 这里没有独立文件可返回。后续解析映射和历史路径时由上层取全局文件所在目录。
    if let Some((provider_key, provider_config)) = global_config
        .providers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(provider_name))
    {
        info!(
            "Using provider config for '{}' from global config context key '{}'",
            provider_name, provider_key
        );
        let mut provider_config = provider_config.clone();
        provider_config.normalize_default_group();
        return Ok((provider_config, None));
    }

    warn!(
        "Provider config not found for '{}', using defaults",
        provider_name
    );
    Ok((ProviderConfig::default(), None))
}
