//! `config_loader` 模块测试。
//!
//! 本文件主要覆盖以下回归场景：
//! - 供应商名称大小写归一化与配置回退顺序；
//! - `inventory_seed_files` 的跨平台绝对/相对路径处理；
//! - 去兼容化后的映射路径行为（不再支持旧别名路径）。

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use crate::{
    model::config::{
        defaults::CommonDefaultsConfig, global::GlobalConfig, provider::ProviderConfig,
    },
    runtime::cli::Cli,
};

use super::{
    embedded_mapping_provider_names, global::load_global_config, load, load_embedded_field_mapping,
    load_field_mapping, load_provider_config, resolve_inventory_seed_paths,
};

/// 全局内嵌配置的供应商键允许大小写差异。
#[test]
fn load_provider_config_matches_global_key_case_insensitively() {
    // 验证 global.providers 键名大小写不敏感匹配。
    let mut global = GlobalConfig::default();
    let provider = ProviderConfig {
        defaults: CommonDefaultsConfig {
            asset_account: Some("Assets:Broker:Case:Cash".to_string()),
            ..CommonDefaultsConfig::default()
        },
        ..ProviderConfig::default()
    };

    global
        .providers
        .insert("MyProvider".to_string(), provider.clone());

    let (loaded, source_path) =
        load_provider_config(Path::new("__missing__.yml"), "myprovider", &global)
            .expect("global provider context lookup should work");

    assert!(source_path.is_none());
    assert_eq!(
        loaded.default_asset_account.as_deref(),
        Some("Assets:Broker:Case:Cash")
    );
}

/// 文件查找之前先规范供应商名，避免大小写影响默认路径。
#[test]
fn load_normalizes_provider_name_before_resolving_paths() {
    // 验证入口 `load` 会先把 provider 名标准化为小写，再参与路径查找。
    use clap::Parser;
    let cli = Cli::parse_from([
        "test",
        "-p",
        "WECHAT",
        "-s",
        "dummy.csv",
        "-c",
        "__missing__.yml",
    ]);

    let loaded =
        load(&cli).expect("uppercase provider name should still resolve config and mapping");
    assert!(loaded.mapping.date.is_some() || loaded.mapping.amount.is_some());
}

/// 缺少首选文件时继续查找分类目录。
#[test]
fn load_provider_config_falls_back_to_categorized_layout() {
    // 验证 provider 配置会优先回退到分层目录结构。
    let global = GlobalConfig::default();

    let (_provider, source_path) =
        load_provider_config(Path::new("__missing__.yml"), "wechat", &global)
            .expect("provider config should fallback to categorized config path");

    let source_path = source_path.expect("fallback provider config path should be recorded");
    let normalized = source_path.to_string_lossy().replace('\\', "/");
    assert!(
        normalized.ends_with("config/third_party/wechat.yml"),
        "expected categorized config path, got {}",
        normalized
    );
}

/// 映射查找也要遵循分类目录布局。
#[test]
fn load_field_mapping_falls_back_to_categorized_layout() {
    // 验证 mapping 文件缺省时会命中新分层目录。
    let provider = ProviderConfig::default();

    let (mapping, _, _) = load_field_mapping(
        None,
        &provider,
        "wechat",
        Path::new("config/third_party/wechat.yml"),
    )
    .expect("field mapping should fallback to categorized mapping path");
    assert!(mapping.date.is_some() || mapping.amount.is_some());
}

/// 缺少可回退的映射文件时仍能使用内嵌版本。
#[test]
fn load_field_mapping_falls_back_to_embedded_when_file_missing() {
    // mapping_file 指向的路径不存在时，应回退到内嵌 mapping 而非报错。
    let provider = ProviderConfig {
        mapping_file: Some("mapping/nonexistent.yml".to_string()),
        ..ProviderConfig::default()
    };

    let result = load_field_mapping(
        None,
        &provider,
        "wechat",
        Path::new("config/third_party/wechat.yml"),
    );
    assert!(
        result.is_ok(),
        "should fall back to embedded mapping when file is missing"
    );
}

/// 历史文件相对配置目录解析，不能随运行目录漂移。
#[test]
fn resolves_relative_inventory_seed_paths_against_config_base() {
    // 验证相对路径按配置文件目录解析，绝对路径保持原样。
    let mut provider = ProviderConfig {
        inventory_seed_files: vec![
            "transactions/2025/12/galaxy.bean".to_string(),
            "C:/already/absolute.bean".to_string(),
        ],
        ..ProviderConfig::default()
    };

    resolve_inventory_seed_paths(&mut provider, Path::new("config-new/galaxy.yml"));

    let normalized_first = provider.inventory_seed_files[0].replace('\\', "/");
    assert!(normalized_first.ends_with("config-new/transactions/2025/12/galaxy.bean"));
    assert_eq!(
        provider.inventory_seed_files[1],
        "C:/already/absolute.bean".to_string()
    );
}

/// 即使在非 Windows 平台也不能给网络绝对路径添加配置目录。
#[test]
fn keeps_windows_unc_inventory_seed_paths_unchanged() {
    // 验证 Windows UNC 路径会被识别为“有效绝对路径”且不被改写。
    let mut provider = ProviderConfig {
        inventory_seed_files: vec![
            r"\\nas\beancount\inventory\seed.bean".to_string(),
            "transactions/2026/01/current.bean".to_string(),
        ],
        ..ProviderConfig::default()
    };

    resolve_inventory_seed_paths(&mut provider, Path::new("config-new/galaxy.yml"));

    assert_eq!(
        provider.inventory_seed_files[0],
        r"\\nas\beancount\inventory\seed.bean".to_string()
    );
    let normalized_second = provider.inventory_seed_files[1].replace('\\', "/");
    assert!(normalized_second.ends_with("config-new/transactions/2026/01/current.bean"));
}

/// 旧路径前缀失效时允许回退到内嵌模板。
#[test]
fn load_field_mapping_falls_back_to_embedded_for_legacy_prefix() {
    // 即使 mapping_file 使用旧 src/mapping/* 前缀，文件不存在时也应回退内嵌 mapping。
    let provider = ProviderConfig {
        mapping_file: Some("src/mapping/yinhe.yml".to_string()),
        ..ProviderConfig::default()
    };

    let result = load_field_mapping(
        None,
        &provider,
        "yinhe",
        &PathBuf::from("config/galaxy.yml"),
    );
    assert!(
        result.is_ok(),
        "should fall back to embedded mapping when legacy prefix file is missing"
    );
}

/// 内置供应商应能从编译进来的原文恢复映射。
#[test]
fn load_embedded_field_mapping_supports_builtin_provider() {
    for provider in embedded_mapping_provider_names() {
        let mapping = load_embedded_field_mapping(provider)
            .expect("embedded mapping loading should not fail")
            .unwrap_or_else(|| panic!("{} should have an embedded mapping", provider));

        assert!(
            mapping.date.is_some() || mapping.amount.is_some(),
            "embedded mapping for {} should contain core fields",
            provider
        );
    }
}

/// 将磁盘上的发布映射和编译期索引逐项核对。
#[test]
fn embedded_mapping_index_covers_all_mapping_files() {
    let embedded: BTreeSet<String> = embedded_mapping_provider_names()
        .into_iter()
        .map(ToString::to_string)
        .collect();

    let disk = mapping_provider_names_on_disk();

    assert_eq!(
        embedded, disk,
        "embedded mapping index should cover mapping/ directory exactly"
    );
}

/// 未知供应商应返回空，由上层决定是否缺少必需配置。
#[test]
fn load_embedded_field_mapping_returns_none_for_unknown_provider() {
    let mapping = load_embedded_field_mapping("__unknown_provider__")
        .expect("embedded mapping lookup should not fail");
    assert!(mapping.is_none());
}

/// 从磁盘独立推导预期集合，避免用被测索引验证自身。
fn mapping_provider_names_on_disk() -> BTreeSet<String> {
    let mapping_root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/mapping"));
    let mut providers = BTreeSet::new();

    collect_provider_names(mapping_root, &mut providers);
    providers
}

/// 递归收集不同类别下的映射名。
fn collect_provider_names(dir: &Path, providers: &mut BTreeSet<String>) {
    let entries = fs::read_dir(dir).expect("mapping directory should be readable");
    for entry in entries {
        let path = entry.expect("directory entry should be readable").path();
        if path.is_dir() {
            collect_provider_names(&path, providers);
            continue;
        }

        let is_yaml = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.eq_ignore_ascii_case("yml"))
            .unwrap_or(false);
        if !is_yaml {
            continue;
        }

        let provider = path
            .file_stem()
            .and_then(|name| name.to_str())
            .map(|name| name.to_ascii_lowercase())
            .expect("mapping filename should have a valid UTF-8 stem");
        providers.insert(provider);
    }
}

/// 为全局和供应商配置提供一致的默认值样本。
fn defaults_fixture(kind: &str, account: &str) -> PathBuf {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "beancount-{kind}-default-group-{}-{unique}",
        std::process::id()
    ));
    fs::create_dir(&root).unwrap();
    let path = root.join(format!("{kind}.yml"));
    let name = if kind == "provider" {
        "name: test\n"
    } else {
        ""
    };
    fs::write(
        &path,
        format!(
            r#"{name}default:
  asset_account: "Assets:{account}:Cash"
  expense_account: "Expenses:{account}"
  income_account: "Income:{account}"
  currency: "USD"
"#
        ),
    )
    .unwrap();
    path
}

/// 加载独立供应商文件后检查默认分组已展开。
#[test]
fn load_provider_config_normalizes_default_group_fields() {
    let provider_path = defaults_fixture("provider", "Test");
    let global = GlobalConfig::default();
    let (provider, source_path) =
        load_provider_config(&provider_path, "test", &global).expect("provider config should load");

    assert_eq!(
        source_path.expect("provider source path should exist"),
        provider_path
    );
    assert_eq!(
        provider.default_asset_account.as_deref(),
        Some("Assets:Test:Cash")
    );
    assert_eq!(
        provider.default_expense_account.as_deref(),
        Some("Expenses:Test")
    );
    assert_eq!(
        provider.default_income_account.as_deref(),
        Some("Income:Test")
    );
    assert_eq!(provider.default_currency.as_deref(), Some("USD"));

    fs::remove_dir_all(provider_path.parent().unwrap()).unwrap();
}

/// 加载全局文件后检查默认账户和币种可直接取用。
#[test]
fn load_global_config_normalizes_default_group_fields() {
    let global_path = defaults_fixture("global", "Global");
    let (global, source_path) =
        load_global_config(Some(global_path.as_path())).expect("global config should load");

    assert_eq!(
        source_path.expect("global source path should exist"),
        global_path
    );
    assert_eq!(
        global.default_asset_account.as_deref(),
        Some("Assets:Global:Cash")
    );
    assert_eq!(
        global.default_expense_account.as_deref(),
        Some("Expenses:Global")
    );
    assert_eq!(
        global.default_income_account.as_deref(),
        Some("Income:Global")
    );
    assert_eq!(global.default_currency, "USD");

    fs::remove_dir_all(global_path.parent().unwrap()).unwrap();
}
