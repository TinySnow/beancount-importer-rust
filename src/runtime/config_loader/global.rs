use std::path::{Path, PathBuf};

use log::{info, warn};

use crate::{error::ImporterResult, model::config::global::GlobalConfig};

use super::yaml::load_yaml_file;

/// 加载全局配置。
///
/// 当未显式指定路径时，按固定候选路径查找；找不到则使用默认值。
pub(super) fn load_global_config(
    path: Option<&Path>,
) -> ImporterResult<(GlobalConfig, Option<PathBuf>)> {
    let file = path.unwrap_or_else(|| Path::new("config/global.yml"));
    if path.is_none() && !file.try_exists()? {
        warn!("stage=config global=defaults");
        return Ok((GlobalConfig::default(), None));
    }
    info!("stage=config global={}", file.display());
    let mut config: GlobalConfig = load_yaml_file(file, "global config")?;
    config.normalize_default_group();
    Ok((config, Some(file.to_owned())))
}
