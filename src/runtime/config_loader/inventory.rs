//! 把历史账本的相对路径接到配置文件所在目录。目录展开、去重和排序由库存模块完成。
//!
use std::path::Path;

use crate::model::config::provider::ProviderConfig;

/// 判断字符串路径是否应视为“已绝对化路径”（跨平台）。
///
/// 除了 `Path::is_absolute()`，还兼容：
/// - Windows 盘符路径：`C:/...`、`C:\...`
/// - Windows UNC 路径：`\\server\share\...`
fn is_effectively_absolute_path(raw: &str) -> bool {
    Path::new(raw).is_absolute()
        || raw.starts_with("\\\\")
        || matches!(raw.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic())
}

/// 只改写相对路径。配置路径本身也可能是相对的，最终规范化要等扫描实际文件时完成。
pub(super) fn resolve_inventory_seed_paths(
    provider_config: &mut ProviderConfig,
    config_base_path: &Path,
) {
    let dir = config_base_path.parent().unwrap_or_else(|| Path::new("."));
    for path in &mut provider_config.inventory_seed_files {
        if !is_effectively_absolute_path(path) {
            *path = dir.join(&*path).to_string_lossy().into_owned();
        }
    }
}
