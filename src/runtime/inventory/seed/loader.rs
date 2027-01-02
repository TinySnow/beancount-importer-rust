//! 先在预检阶段固定历史文件清单，实际出现成本过账时才读内容、按日回放。
//!
//! 同日按规范路径顺序、再按文件中的行序处理。历史告警使用从 1 开始的文件序号，
//! 所以即使某个文件没有符合截止日的交易，也不能把它从清单中删掉后重新编号。
use super::super::InventoryState;
use super::parser::{parse_seed_posting_line, parse_seed_transaction_date};
use crate::error::{ImporterError, ImporterResult};
use chrono::NaiveDate;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

/// 单元测试用的组合入口，便于直接验证扫描、截止日和扣减后的余额。
#[cfg(test)]
pub(crate) fn load_seed_inventory_from_files(
    paths: &[String],
    exclude: &[String],
    cutoff: Option<NaiveDate>,
) -> ImporterResult<InventoryState> {
    replay(&seed_files(paths, exclude)?, cutoff)
}

/// 展开历史目录并以规范路径去重。固定顺序既用于跨文件回放，也用于检查路径冲突。
pub(crate) fn seed_files(
    paths: &[String],
    exclude: &[String],
) -> ImporterResult<BTreeSet<PathBuf>> {
    let mut files = BTreeSet::new();
    for path in paths {
        collect(Path::new(path), exclude, &mut files)
            .map_err(|e| ImporterError::Io(e).with_context(format!("seed={path}")))?;
    }
    Ok(files)
}

/// 从空库存开始重放，`cutoff` 是不包含在内的第一天。返回剩余批次及待报告的历史位置。
pub(crate) fn replay(
    files: &BTreeSet<PathBuf>,
    cutoff: Option<NaiveDate>,
) -> ImporterResult<InventoryState> {
    let mut entries = Vec::new();
    for (index, file) in files.iter().enumerate() {
        let seed = index + 1;
        let content = fs::read_to_string(file).map_err(|e| {
            ImporterError::Io(e).with_context(format!("stage=inventory seed_index={seed}"))
        })?;
        let mut date = None;
        for (index, line) in content.lines().enumerate() {
            // 每遇到新的顶层行都要重置日期。否则下一条指令下面的缩进行可能误挂到上一笔交易。
            if !line.starts_with(char::is_whitespace) && !line.is_empty() {
                date = parse_seed_transaction_date(line.trim_start_matches('\u{feff}'));
                if date.is_none()
                    && matches!(line.split_whitespace().nth(1), Some("*" | "!" | "txn"))
                {
                    return Err(seed_error(seed, index + 1, "invalid transaction date"));
                }
                continue;
            }
            let Some(day) = date else { continue };
            if cutoff.is_some_and(|limit| day >= limit) {
                continue;
            }
            // 卖出成本没写日期意味着不限买入日。只有买入登记时才补日期。
            let Some(posting) = parse_seed_posting_line(line)
                .map_err(|reason| seed_error(seed, index + 1, reason))?
            else {
                continue;
            };
            if posting.quantity.is_zero() {
                continue;
            }
            entries.push((day, posting, seed, index + 1));
        }
    }
    // 稳定排序保留同日原始顺序。文件名不能代替交易日期，跨月文件也可能交叉覆盖。
    entries.sort_by_key(|entry| entry.0);
    let mut inventory = InventoryState::default();
    for (day, posting, seed, line) in entries {
        let lots = inventory
            .lots
            .entry((posting.account, posting.commodity))
            .or_default();
        if posting.quantity.is_sign_positive() {
            if let Some(cost) = posting.cost {
                lots.buy(posting.quantity, cost, day);
            }
        } else {
            // 旧的卖出只需消耗库存，无须再次生成分录。剩余缺口不能用未来买入倒填。
            let remaining = lots
                .consume(posting.quantity.abs(), posting.cost.as_ref(), |_, _| {})
                .map_err(|reason| seed_error(seed, line, reason))?;
            if !remaining.is_zero() {
                inventory.unmatched_seeds.push((seed, line));
            }
        }
    }
    Ok(inventory)
}

/// 保留历史文件序号和原始物理行号，不在行级原因里回显过账内容。
fn seed_error(seed: usize, line: usize, reason: &str) -> ImporterError {
    ImporterError::Conversion(format!("seed_index={seed} {reason}")).at_row("inventory", line)
}

/// 显式指定的普通文件直接收录。递归扫描才筛选 .bean、.beancount 并跳过排除的子目录。
/// 排除项按目录名比较，忽略 ASCII 大小写，避免把暂存副本也当作另一批买入。
fn collect(path: &Path, exclude: &[String], files: &mut BTreeSet<PathBuf>) -> std::io::Result<()> {
    let meta = path.metadata()?;
    if !meta.is_dir() {
        if !meta.is_file() {
            return Err(std::io::Error::other(
                "expected a regular inventory file or directory",
            ));
        }
        files.insert(path.canonicalize()?);
        return Ok(());
    }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let child = entry.path();
        if entry.file_type()?.is_dir() {
            if !exclude
                .iter()
                .any(|s| entry.file_name().to_string_lossy().eq_ignore_ascii_case(s))
            {
                collect(&child, exclude, files)?;
            }
        } else if child.is_file()
            && child
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("bean") || ext.eq_ignore_ascii_case("beancount")
                })
        {
            files.insert(child.canonicalize()?);
        }
    }
    Ok(())
}
