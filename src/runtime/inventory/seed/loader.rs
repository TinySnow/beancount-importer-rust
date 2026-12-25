//! Replay holdings by transaction date, with deterministic file and line tie breaks.
use super::super::{InventoryLot, InventoryState, lot_matcher::consume_lots};
use super::parser::{parse_seed_posting_line, parse_seed_transaction_date};
use crate::{
    error::{ImporterError, ImporterResult},
    utils::currency_kind::is_fiat_currency,
};
use chrono::NaiveDate;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

pub(crate) fn load_seed_inventory_from_files(
    paths: &[String],
    exclude: &[String],
    cutoff: Option<NaiveDate>,
) -> ImporterResult<InventoryState> {
    let mut files = BTreeSet::new();
    for path in paths {
        collect(Path::new(path), exclude, &mut files).map_err(|e| {
            ImporterError::Io(e).with_context(format!("stage=inventory seed={path}"))
        })?;
    }
    let mut entries = Vec::new();
    for file in &files {
        let content = fs::read_to_string(file).map_err(|e| {
            ImporterError::Io(e).with_context(format!("stage=inventory seed={}", file.display()))
        })?;
        let mut date = None;
        for (index, line) in content.lines().enumerate() {
            if !line.starts_with(char::is_whitespace) && !line.is_empty() {
                date = parse_seed_transaction_date(line.trim_start_matches('\u{feff}'));
                if date.is_none() && matches!(line.split_whitespace().nth(1), Some("*" | "!")) {
                    return Err(ImporterError::Parse {
                        line: index + 1,
                        message: format!(
                            "stage=inventory seed={} invalid transaction date",
                            file.display()
                        ),
                    });
                }
                continue;
            }
            let Some(day) = date else { continue };
            if cutoff.is_some_and(|limit| day >= limit) {
                continue;
            }
            // An absent sell cost date is a wildcard. Only buys inherit their date.
            let Some(posting) = parse_seed_posting_line(line) else {
                if line.contains('{')
                    && line
                        .split_whitespace()
                        .next()
                        .is_some_and(|a| a.contains(':') && !a.ends_with(':'))
                {
                    return Err(ImporterError::Parse {
                        line: index + 1,
                        message: format!(
                            "stage=inventory seed={} unsupported position",
                            file.display()
                        ),
                    });
                }
                continue;
            };
            if is_fiat_currency(&posting.commodity) || posting.quantity.is_zero() {
                continue;
            }
            if posting.cost.is_none() && line.contains('{') && !line.contains("{}") {
                return Err(ImporterError::Parse {
                    line: index + 1,
                    message: format!("stage=inventory seed={} invalid cost", file.display()),
                });
            }
            entries.push((day, posting, file, index + 1));
        }
    }
    entries.sort_by_key(|entry| entry.0);
    let mut inventory = InventoryState::default();
    for (day, posting, file, line) in entries {
        let lots = inventory
            .lots
            .entry((posting.account, posting.commodity))
            .or_default();
        if posting.quantity.is_sign_positive() {
            if let Some(mut cost) = posting.cost {
                cost.date.get_or_insert(day);
                lots.push_back(InventoryLot {
                    remaining: posting.quantity,
                    cost,
                });
            }
        } else {
            let (_, remaining) = consume_lots(lots, posting.quantity.abs(), posting.cost.as_ref());
            if !remaining.is_zero() {
                log::warn!(
                    "stage=inventory seed={} line={line} unmatched={remaining} check prior holdings",
                    file.display()
                );
            }
        }
    }
    Ok(inventory)
}

fn collect(path: &Path, exclude: &[String], files: &mut BTreeSet<PathBuf>) -> std::io::Result<()> {
    if !path.is_dir() {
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
