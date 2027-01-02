//! Replay holdings by transaction date, with deterministic file and line tie breaks.
use super::super::InventoryState;
use super::parser::{parse_seed_posting_line, parse_seed_transaction_date};
use crate::error::{ImporterError, ImporterResult};
use chrono::NaiveDate;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

#[cfg(test)]
pub(crate) fn load_seed_inventory_from_files(
    paths: &[String],
    exclude: &[String],
    cutoff: Option<NaiveDate>,
) -> ImporterResult<InventoryState> {
    replay(&seed_files(paths, exclude)?, cutoff)
}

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
            // An absent sell cost date is a wildcard. Only buys inherit their date.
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

fn seed_error(seed: usize, line: usize, reason: &str) -> ImporterError {
    ImporterError::Conversion(format!("seed_index={seed} {reason}")).at_row("inventory", line)
}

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
