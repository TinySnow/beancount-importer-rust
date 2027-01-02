use std::path::{Path, PathBuf};

use log::info;

use crate::{
    error::{ImporterError, ImporterResult},
    model::{config::provider::ProviderConfig, mapping::field_mapping::FieldMapping},
};

use super::{layout::PROVIDER_CATEGORY_DIRS, yaml::load_yaml_source};

include!(concat!(env!("OUT_DIR"), "/embedded_mappings.rs"));

/// Return the actual file used, including implicit defaults, for overlap checks.
pub(super) fn load_field_mapping(
    cli_mapping: Option<&Path>,
    provider_config: &ProviderConfig,
    provider_name: &str,
    config_base_path: &Path,
) -> ImporterResult<(FieldMapping, Option<PathBuf>, bool)> {
    let load = |path: PathBuf| {
        info!("stage=config mapping={}", path.display());
        let (value, source) = load_yaml_source(&path, "field mapping")?;
        let stock = cli_mapping.is_none()
            && provider_config.mapping_file.is_none()
            && embedded_mapping_yaml(provider_name) == Some(source.as_str());
        Ok((value, Some(path), stock))
    };
    if let Some(path) = cli_mapping {
        return load(path.to_owned());
    }
    let dir = config_base_path.parent().unwrap_or(Path::new("."));
    let configured = provider_config.mapping_file.as_deref().map(PathBuf::from);
    let defaults = PROVIDER_CATEGORY_DIRS
        .into_iter()
        .map(|category| PathBuf::from(format!("mapping/{category}/{provider_name}.yml")));
    for path in configured.into_iter().chain(defaults) {
        for candidate in [dir.join(&path), path.clone()] {
            if candidate.try_exists()? {
                return load(candidate);
            }
        }
        if provider_config.mapping_file.as_deref().map(Path::new) == Some(path.as_path()) {
            log::warn!(
                "stage=config missing mapping_file={} using fallback provider={provider_name}",
                path.display()
            );
        }
    }
    let mapping = load_embedded_field_mapping(provider_name)?.ok_or_else(|| {
        ImporterError::Config(format!(
            "No field mapping file found for provider '{provider_name}', supply --mapping"
        ))
    })?;
    info!("stage=config mapping=embedded provider={provider_name}");
    Ok((mapping, None, true))
}

/// 加载内嵌字段映射（仅内置供应商）。
pub(super) fn load_embedded_field_mapping(
    provider_name: &str,
) -> ImporterResult<Option<FieldMapping>> {
    let Some(yaml) = embedded_mapping_yaml(provider_name) else {
        return Ok(None);
    };

    let yaml = yaml.strip_prefix('\u{feff}').unwrap_or(yaml);
    let mapping = serde_yaml::from_str::<FieldMapping>(yaml).map_err(|e| {
        ImporterError::Yaml(e).with_context(format!(
            "Failed to parse embedded field mapping for provider '{}'",
            provider_name
        ))
    })?;

    Ok(Some(mapping))
}

fn embedded_mapping_yaml(provider_name: &str) -> Option<&'static str> {
    let provider_name = provider_name.to_ascii_lowercase();
    EMBEDDED_FIELD_MAPPINGS
        .iter()
        .find_map(|(provider, yaml)| (*provider == provider_name).then_some(*yaml))
}

#[cfg(test)]
pub(super) fn embedded_mapping_provider_names() -> Vec<&'static str> {
    EMBEDDED_FIELD_MAPPINGS
        .iter()
        .map(|(provider, _)| *provider)
        .collect()
}
