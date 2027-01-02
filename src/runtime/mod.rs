//! 从一组导入要求生成账本。单文件导入也走同一条预检和写出路径。
//!
//! # 两个容易混淆的时间点
//!
//! - 整批预检先查找配置、映射、历史文件，核对所有输入与目标。这样第一项任务
//!   不会覆盖最后一项任务要读的文件。预检固定文件清单，执行时才读取账单和历史内容。
//! - 提交按文件进行。某一项执行失败就停止，前面已成功替换的文件保留。
//!   标准输出也按任务顺序写，已交给管道的字节无法收回。
//!
//! # 跟踪一笔交易
//!
//! 从 `import` 进入 `reader` 的逐行回调，再到 `pipeline`。普通收支在读入时生成分录，
//! 证券通过 `sorting` 先排成交顺序，再用 `inventory` 匹配买入批次，交给 `pnl` 算收益。
//! 两条路径都在 `writer` 汇总指令并暂存正文。文件目标最后由 `write_atomic` 提交。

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
    /// 批次默认严格度。单项可以覆盖它，命令行强制严格时所有任务都必须严格。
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

/// 执行单文件或批量导入。手工构造 [`Cli`] 时也会检查批量参数冲突。
///
/// 批量模式沿用文件里的日志级别，除非给了安静、详细或非默认级别。
/// 单文件模式未指定输出时写标准输出。返回错误时可沿错误链查找失败阶段。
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

/// 直接以批次文件为入口，使用文件中的日志级别和严格度。任务按声明顺序执行。
pub fn run_batch(path: &Path) -> ImporterResult<()> {
    batch_import(path, false, None)
}

/// 展开批次文件，把每个任务转换成与单文件导入相同的参数，并附上从 1 开始的任务号。
fn batch_import(
    path: &Path,
    force_strict: bool,
    level: Option<log::LevelFilter>,
) -> ImporterResult<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    // 仅对任务里填写的路径做展开。前导独立的 ~ 指向主目录，其他相对路径跟随批次文件。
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
                // 用 Option 区分“继承批次”和“明确关闭”。命令行 --strict 的约束最后生效。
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

/// 先收齐整批实际使用的路径并校验交集，再依次执行任务。
///
/// 运行时才发现的表头错误、坏行或磁盘故障仍可能让后续任务失败。
/// 这里不持有整批输出的副本，因此无法跨文件回滚。
fn import(tasks: Vec<(Cli, String)>, batch: Option<&Path>) -> ImporterResult<()> {
    let registry = ProviderRegistry::global();
    let mut inputs = HashSet::new();
    if let Some(path) = batch {
        inputs.insert(path.canonicalize()?);
    }
    let mut outputs = std::collections::BTreeMap::new();
    let mut ready = Vec::with_capacity(tasks.len());
    // 相同选项只做一次配置预检。共享的计划不包含账单内容、历史余额或已渲染的分录。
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
        // 严格度影响读取器怎样处理坏行，必须参与缓存键。源文件与目标各自保存在 ready 中。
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
    // 必须等最后一个任务也选完映射和历史目录后再检查，才能挡住跨任务覆盖。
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
                        // 读取器会直接传回转换、结算或渲染错误。已有定位的错误沿用原阶段。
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

/// 校验目标文件名并规范化父目录。新账本尚不存在，只能先解析已有的目录。
/// 拒绝符号链接和保留后缀，避免把跳转目标或另一项任务的临时文件当成普通输出。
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

/// 将单个账本写入同目录的独占临时文件，同步成功后再改名替换。
///
/// `create_new` 同时完成占位和争用检查。只有获得占位的写入者能进入清理分支，
/// 否则一次失败的重试就可能删除另一进程正在写的账本。异常退出留下的文件需人工核实。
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
        // 覆盖已有账本时沿用其权限。新文件在 Unix 上只给所有者读写权限。
        if let Ok(metadata) = path.metadata() {
            file.set_permissions(metadata.permissions())?;
        }
        write(&mut file)?;
        file.sync_all()
            .map_err(|e| ImporterError::Io(e).with_context("stage=sync"))?;
        // 先关闭写句柄再改名。到这一步为止，旧账本仍能按原路径读取。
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

    /// 让多个写入者争用一个目标并模拟半途超时，旧的完整文件必须能保住。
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
