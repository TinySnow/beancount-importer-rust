//! 运行时编排入口模块。
//!
//! 该模块负责串联导入执行链路：加载配置、调用供应商解析、按规则转换交易、
//! 执行排序/库存/PnL 后处理，并最终写出 Beancount 文本。
//!
//! 运行时子模块职责：
//! - `config_loader`：读取并组装运行配置；
//! - `pipeline`：执行记录转换与后处理编排；
//! - `sorting`：写出前确定性排序；
//! - `inventory`：基于库存信息补全推断成本；
//! - `pnl`：写入逐笔收益元数据；
//! - `cli`：命令行参数与日志级别模型；
//! - `reader`：表格读取与映射实现；
//! - `writer`：Beancount 文本写出实现；
//! - `provider_registry`：供应商注册与检索。

/// 命令行参数与日志级别定义。
///
/// 放在 runtime 层，避免将“进程入口参数”混入纯领域模型层。
pub mod cli;
mod config_loader;
mod inventory;
mod pipeline;
mod pnl;
pub mod provider_registry;
pub mod reader;
mod sorting;
pub mod writer;

use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    fs, io,
    path::{Path, PathBuf},
    rc::Rc,
};

use log::info;
use serde::Deserialize;

use self::cli::{Cli, log_level::LogLevel};
use crate::utils::init::init_logger;
use crate::{
    error::{ImporterError, ImporterResult},
    runtime::{
        config_loader::load, pipeline::transform_records, provider_registry::ProviderRegistry,
    },
};

// ---------------------------------------------------------------------------
// 批量导入模式
// ---------------------------------------------------------------------------

/// 批量导入任务配置（对应 `batch.yml` 顶层结构）。
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchConfig {
    /// 任务列表
    imports: Vec<BatchItem>,
    /// 全局日志级别覆盖（可选，等同于 --log-level）
    #[serde(default)]
    log_level: Option<LogLevel>,
    /// 全局严格模式覆盖（可选，等同于 --strict）
    #[serde(default)]
    strict: bool,
}

/// 批量导入中的单条任务。
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchItem {
    /// 数据提供方标识
    provider: String,
    /// 数据源文件路径（相对于 batch 文件所在目录）
    source: PathBuf,
    /// 供应商配置文件路径（相对于 batch 文件所在目录，可选）
    config: Option<PathBuf>,
    /// 字段映射文件路径（相对于 batch 文件所在目录，可选）
    #[serde(alias = "mapping")]
    mapping_file: Option<PathBuf>,
    /// 输出文件路径（相对于 batch 文件所在目录，可选）
    output: Option<PathBuf>,
    /// 全局配置文件路径（可选）
    global_config: Option<PathBuf>,
    /// 逐任务严格模式覆盖（可选）
    #[serde(default)]
    strict: Option<bool>,
}

/// Both CLI and library use the same dispatch and validation.
pub fn run(cli: Cli) -> ImporterResult<()> {
    if let Some(batch) = &cli.batch {
        if cli.source.is_some()
            || cli.provider.is_some()
            || cli.output.is_some()
            || cli.mapping.is_some()
            || cli.global_config.is_some()
            || cli.config != Path::new("config.yml")
        {
            return Err(ImporterError::Config(
                "--batch conflicts with single import arguments".into(),
            ));
        }
        let level = (cli.verbose || cli.quiet || cli.log_level != LogLevel::Warn)
            .then(|| cli.effective_log_level());
        return batch_import(batch, cli.strict, level);
    }
    init_logger(cli.effective_log_level());
    import(vec![(cli, String::new())], None)
}

pub fn run_batch(path: &Path) -> ImporterResult<()> {
    batch_import(path, false, None)
}

fn batch_import(
    path: &Path,
    force_strict: bool,
    level: Option<log::LevelFilter>,
) -> ImporterResult<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let resolve = |p: PathBuf| {
        if let Ok(tail) = p.strip_prefix("~")
            && let Some(home) = std::env::home_dir()
        {
            home.join(tail)
        } else {
            dir.join(p)
        }
    };
    let batch: BatchConfig = config_loader::yaml::load_yaml_file(path, "batch")?;
    let log_level = batch.log_level.unwrap_or_default();
    init_logger(level.unwrap_or_else(|| log_level.to_level_filter()));
    if batch.imports.is_empty() {
        return Err(ImporterError::Config(format!(
            "batch={} imports must contain at least one task",
            path.display()
        )));
    }
    let total = batch.imports.len();
    let mut tasks = Vec::with_capacity(total);
    for (index, item) in batch.imports.into_iter().enumerate() {
        let context = format!("batch={} task={}/{}", path.display(), index + 1, total);
        let config = item.config.map(resolve);
        if let Some(file) = &config
            && !file.is_file()
        {
            return Err(ImporterError::Config(format!(
                "stage=config {context} missing config {}",
                file.display()
            )));
        }
        tasks.push((
            Cli {
                provider: Some(item.provider),
                source: Some(resolve(item.source)),
                config: config.unwrap_or_else(|| dir.join("config.yml")),
                global_config: item.global_config.map(resolve),
                mapping: item.mapping_file.map(resolve),
                output: item.output.map(resolve),
                strict: force_strict || item.strict.unwrap_or(batch.strict),
                log_level,
                quiet: false,
                verbose: false,
                batch: None,
            },
            context,
        ));
    }
    import(tasks, Some(path))
}

// Both modes build the full set of actual inputs before opening any destination.
fn import(tasks: Vec<(Cli, String)>, batch: Option<&Path>) -> ImporterResult<()> {
    let registry = ProviderRegistry::global();
    let mut inputs = HashSet::new();
    if let Some(path) = batch {
        inputs.insert(path.canonicalize()?);
    }
    let mut outputs = std::collections::BTreeMap::new();
    let mut ready = Vec::with_capacity(tasks.len());
    // Identical options in one batch share immutable, preflighted inputs.
    // Each task still reads its own source and builds its own FIFO and ledger.
    let mut plans = HashMap::new();
    for (cli, task) in &tasks {
        let name = cli
            .provider
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| ImporterError::Config("missing --provider".into()))?;
        let source = cli
            .source
            .as_deref()
            .filter(|s| !s.as_os_str().is_empty())
            .ok_or_else(|| ImporterError::Config(format!("{task} missing --source")))?;
        let context = format!("{task} provider={name} source={}", source.display())
            .trim_start()
            .to_owned();
        let provider = registry.get(name).ok_or_else(|| {
            ImporterError::Config(format!(
                "stage=preflight {context} unknown provider, available: {}",
                registry.list_providers().join(", ")
            ))
        })?;
        if !source.is_file() {
            return Err(ImporterError::Config(format!(
                "stage=preflight {context} expected a readable input file"
            )));
        }
        if batch.is_none() && cli.config != Path::new("config.yml") && !cli.config.is_file() {
            return Err(ImporterError::Config(format!(
                "stage=config {context} missing --config {}",
                cli.config.display()
            )));
        }
        inputs.insert(source.canonicalize()?);
        let key = (
            name,
            cli.config.as_os_str(),
            cli.global_config.as_deref().map(Path::as_os_str),
            cli.mapping.as_deref().map(Path::as_os_str),
            cli.strict,
        );
        let loaded = match plans.entry(key) {
            Entry::Occupied(plan) => Rc::clone(plan.get()),
            Entry::Vacant(slot) => {
                let plan =
                    load(cli).map_err(|e| e.with_context(format!("stage=config {context}")))?;
                for file in plan.files.iter().flatten() {
                    inputs.insert(file.canonicalize()?);
                }
                inputs.extend(plan.seeds.iter().cloned());
                Rc::clone(slot.insert(Rc::new(plan)))
            }
        };
        let output = cli
            .output
            .as_deref()
            .map(output_path)
            .transpose()
            .map_err(|e| e.with_context(format!("stage=preflight {context}")))?;
        if let Some(ref dest) = output
            && outputs.insert(dest.clone(), context.clone()).is_some()
        {
            return Err(ImporterError::Config(format!(
                "stage=preflight {context} duplicate batch output {}",
                dest.display()
            )));
        }
        ready.push((provider, source, output, loaded, context));
    }
    for (dest, context) in outputs {
        if inputs.contains(&dest) {
            return Err(ImporterError::Config(format!(
                "stage=preflight {context} output={} overlaps input",
                dest.display()
            )));
        }
    }
    for (provider, source, output, loaded, context) in ready {
        let process = |out: &mut dyn io::Write| -> ImporterResult<()> {
            info!("stage=read {context} strict={}", loaded.reader.strict_mode);
            let transactions = transform_records(provider.as_ref(), &loaded, |emit| {
                loaded
                    .reader
                    .visit(source, Some(&loaded.mapping), emit)
                    .map_err(|e| match e {
                        // Streaming callbacks may fail during mapping, settlement or rendering.
                        ImporterError::Row { .. } | ImporterError::Internal(_) => e,
                        _ => e.with_context("stage=read"),
                    })
            })?;
            let count = transactions.count;
            transactions
                .write(out)
                .map_err(|e| ImporterError::Io(e).with_context("stage=write"))?;
            info!("stage=render {context} transactions={count}");
            Ok(())
        };
        if let Some(dest) = output {
            write_atomic(&dest, process)
                .map_err(|e| e.in_task(format!("{context} output={}", dest.display())))?;
            info!("stage=commit {context} output={} status=ok", dest.display());
        } else {
            process(&mut io::stdout().lock()).map_err(|e| e.in_task(context))?;
        }
    }
    Ok(())
}

fn output_path(path: &Path) -> ImporterResult<PathBuf> {
    let name = path.file_name().ok_or_else(|| {
        ImporterError::Config(format!(
            "expected an output filename, got {}",
            path.display()
        ))
    })?;
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("importing"))
    {
        return Err(ImporterError::Config(format!(
            "output={} reserved staging extension .importing",
            path.display()
        )));
    }
    if path.try_exists()? && !fs::symlink_metadata(path)?.is_file() || path.is_symlink() {
        return Err(ImporterError::Config(format!(
            "output={} must be a regular file, not a symlink or directory",
            path.display()
        )));
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    Ok(parent
        .canonicalize()
        .map_err(|e| {
            ImporterError::Io(e).with_context(format!("output directory {}", parent.display()))
        })?
        .join(name))
}

/// Exclusive creation also rejects concurrent writers. A failed run can only
/// unlink its own staging file. Never truncate the last successful ledger.
fn write_atomic(
    path: &Path,
    write: impl FnOnce(&mut dyn io::Write) -> ImporterResult<()>,
) -> ImporterResult<()> {
    let pending = path.with_added_extension("importing");
    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&pending).map_err(|e| {
        ImporterError::Io(e).with_context(format!(
            "stage=reserve path={} check concurrent imports or abandoned staging file",
            pending.display()
        ))
    })?;
    let result = (|| {
        if let Ok(metadata) = path.metadata() {
            file.set_permissions(metadata.permissions())?;
        }
        write(&mut file)?;
        file.sync_all()
            .map_err(|e| ImporterError::Io(e).with_context("stage=sync"))?;
        drop(file);
        fs::rename(&pending, path).map_err(|e| ImporterError::Io(e).with_context("stage=commit"))
    })();
    if result.is_err()
        && let Err(err) = fs::remove_file(&pending)
    {
        log::warn!("stage=cleanup path={} {err}", pending.display());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn overlapping_writers_and_late_timeout_preserve_the_last_complete_file() {
        let dir = std::env::temp_dir().join(format!("import-overlap-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("book.bean");
        fs::write(&path, b"previous").unwrap();
        let result = write_atomic(&path, |out| {
            out.write_all(b"incomplete")?;
            thread::scope(|scope| {
                for _ in 0..16 {
                    scope.spawn(|| {
                        let error = write_atomic(&path, |_| Ok(())).unwrap_err();
                        assert!(error.to_string().contains("stage=reserve"));
                        assert_eq!(fs::read(&path).unwrap(), b"previous");
                    });
                }
            });
            Err(io::Error::from(io::ErrorKind::TimedOut).into())
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"previous");
        write_atomic(&path, |out| Ok(out.write_all(b"complete")?)).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"complete");
        fs::remove_dir_all(dir).unwrap();
    }
}
