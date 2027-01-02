//! 供应商配置/映射分层目录布局常量。
//!
//! 定义配置加载和映射加载时的候选目录顺序。
//! 两处查找共用顺序。增加类别时还要同步检查供应商注册和发布包的目录结构。

/// 供应商配置/映射分层目录名（按尝试顺序）。
pub(super) const PROVIDER_CATEGORY_DIRS: [&str; 3] = ["third_party", "banks", "securities"];
