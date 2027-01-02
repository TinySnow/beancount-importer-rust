//! Beancount 写出器实现。
//!
//! 本模块定义 [`BeancountWriter`]，负责把标准化 `Transaction`
//! 集合写出为可直接落盘的 Beancount 文本。
//!
//! # 输出阶段
//! 1. （可选）写出 `open` 指令；
//! 2. 写出 `commodity` 指令；
//! 3. 逐笔写出交易主体与过账。
//!
//! # 示例
//! ```rust
//! use beancount_importer_rust::model::{
//!     account::{amount::Amount, posting::Posting},
//!     config::output::OutputConfig,
//!     transaction::Transaction,
//! };
//! use beancount_importer_rust::runtime::writer::beancount_writer::BeancountWriter;
//! use chrono::NaiveDate;
//! use rust_decimal_macros::dec;
//!
//! let tx = Transaction::new(
//!     NaiveDate::from_ymd_opt(2024, 1, 15).expect("valid date"),
//!     "Coffee at Starbucks",
//! )
//! .with_payee("Starbucks")
//! .with_posting(Posting::new("Expenses:Food:Coffee").with_amount(Amount::new(dec!(35), "CNY")))
//! .with_posting(Posting::new("Assets:Cash"));
//!
//! let writer = BeancountWriter::new(OutputConfig::default());
//! let mut output = Vec::new();
//! writer.write(&[tx], &mut output).expect("write should succeed");
//!
//! let rendered = String::from_utf8(output).expect("valid utf8");
//! assert!(rendered.contains("2024-01-15 * \"Starbucks\" \"Coffee at Starbucks\""));
//! assert!(rendered.contains("Expenses:Food:Coffee  35.00 CNY"));
//! ```

mod directives;
mod render;

#[cfg(test)]
mod tests;

use crate::runtime::sorting::CashKey;
use directives::Directives;
use std::{
    collections::BTreeSet,
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
};

use crate::model::{config::output::OutputConfig, transaction::Transaction};

/// 账户在 `open` 指令收集阶段的聚合信息。
#[derive(Debug, Default)]
struct OpenAccountInfo {
    /// 该账户出现过的法币币种集合（去重并保持有序）。
    fiat_currencies: BTreeSet<String>,
    /// 该账户是否出现过非标准法币商品（如基金/证券代码）。
    has_non_fiat: bool,
}

/// Beancount 文本写出器。
///
/// 该类型持有输出配置，并提供将交易集合写出到任意 `Write`
/// 目标的统一入口。
pub struct BeancountWriter {
    /// 当前写出流程使用的配置。
    config: OutputConfig,
}

impl BeancountWriter {
    /// 创建写出器。
    ///
    /// # 参数
    /// - `config`：控制日期格式、精度与额外指令输出的配置。
    ///
    /// # 返回值
    /// - 新的 [`BeancountWriter`] 实例。
    ///
    /// # 示例
    /// ```rust
    /// use beancount_importer_rust::model::config::output::OutputConfig;
    /// use beancount_importer_rust::runtime::writer::beancount_writer::BeancountWriter;
    ///
    /// let writer = BeancountWriter::new(OutputConfig::default());
    /// let _ = writer;
    /// ```
    pub fn new(config: OutputConfig) -> Self {
        Self { config }
    }

    /// 按配置把交易集合写出为 Beancount 文本。
    ///
    /// 输出顺序：
    /// 1. （可选）`open` 指令；
    /// 2. `commodity` 指令；
    /// 3. 逐笔交易。
    ///
    /// # 参数
    /// - `transactions`：待写出的交易切片；
    /// - `writer`：输出目标（文件、内存缓冲区等）。
    ///
    /// # 返回值
    /// - `Ok(())`：全部写出成功；
    /// - `Err(std::io::Error)`：底层写入失败。
    ///
    /// # 示例
    /// ```rust
    /// use beancount_importer_rust::model::{
    ///     account::{amount::Amount, posting::Posting},
    ///     config::output::OutputConfig,
    ///     transaction::Transaction,
    /// };
    /// use beancount_importer_rust::runtime::writer::beancount_writer::BeancountWriter;
    /// use chrono::NaiveDate;
    /// use rust_decimal_macros::dec;
    ///
    /// let tx = Transaction::new(
    ///     NaiveDate::from_ymd_opt(2024, 6, 1).expect("valid date"),
    ///     "Lunch",
    /// )
    /// .with_posting(Posting::new("Expenses:Food").with_amount(Amount::new(dec!(12), "CNY")))
    /// .with_posting(Posting::new("Assets:Cash").with_amount(Amount::new(dec!(-12), "CNY")));
    ///
    /// let writer = BeancountWriter::new(OutputConfig::default());
    /// let mut output = Vec::new();
    /// writer.write(&[tx], &mut output).expect("write should succeed");
    ///
    /// let rendered = String::from_utf8(output).expect("valid utf8");
    /// assert!(rendered.contains("Expenses:Food  12.00 CNY"));
    /// ```
    pub fn write(
        &self,
        transactions: &[Transaction],
        writer: &mut dyn Write,
    ) -> std::io::Result<()> {
        self.config
            .validate()
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
        let mut directives = Directives::default();
        for tx in transactions {
            if matches!(
                tx.event(),
                Some(crate::model::transaction::FinancialEvent::Split { .. })
            ) && tx
                .postings
                .iter()
                .any(|p| p.inferred_cost || p.cost.is_none())
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "unsettled split requires FIFO inventory",
                ));
            }
            directives.collect(self, tx);
        }
        directives.write(self, writer)?;
        write_blocks(transactions, writer, |tx, block| {
            self.write_transaction(tx, block)
        })
    }
}

const BLOCK: usize = 64 * 1024;
const SEQUENTIAL_LIMIT: u64 = 1024 * 1024;
const RANDOM_LIMIT: u64 = 16 * 1024 * 1024;

/// Create exclusively and arrange cleanup before writing any ledger bytes.
fn scratch_file() -> io::Result<File> {
    use std::hash::{BuildHasher, RandomState};

    let dir = std::env::temp_dir();
    let mut options = File::options();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
        options
            .share_mode(0)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE);
    }
    let names = RandomState::new();
    for attempt in 0..32 {
        let id = names.hash_one((std::process::id(), attempt));
        let path = dir.join(format!(".beancount-{id:016x}.tmp"));
        match options.open(&path) {
            Ok(file) => {
                #[cfg(not(windows))]
                std::fs::remove_file(path)?;
                return Ok(file);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

// Batch complete transactions. Propagate the first failed write without
// retrying buffered bytes during drop.
fn write_blocks<T>(
    items: impl IntoIterator<Item = T>,
    writer: &mut dyn Write,
    mut render: impl FnMut(T, &mut Vec<u8>) -> io::Result<()>,
) -> io::Result<()> {
    let mut block = Vec::with_capacity(BLOCK);
    for (index, item) in items.into_iter().enumerate() {
        // 交易之间留一个空行，保证与常见 Beancount 风格一致。
        if index > 0 {
            block.push(b'\n');
        }
        render(item, &mut block)?;
        if block.len() >= BLOCK {
            writer.write_all(&block)?;
            block.clear();
        }
    }
    writer.write_all(&block)?;
    writer.flush()
}

/// CLI output stays private until mapping, settlement and rendering all succeed.
/// Consecutive equal cash keys share a byte range. Settled trades are already ordered.
pub(in crate::runtime) struct Ledger {
    writer: BeancountWriter,
    directives: Directives,
    // Before spilling, block holds the entire body. Afterwards it holds
    // just the pending tail and offset counts bytes already in the file.
    spill: Option<File>,
    block: Vec<u8>,
    offset: u64,
    runs: Vec<(CashKey, u64, u64)>,
    pub(in crate::runtime) count: usize,
}

impl Ledger {
    pub(in crate::runtime) fn new(config: OutputConfig) -> Self {
        Self {
            writer: BeancountWriter::new(config),
            directives: Directives::default(),
            spill: None,
            block: Vec::new(),
            offset: 0,
            runs: Vec::new(),
            count: 0,
        }
    }

    pub(in crate::runtime) fn push(
        &mut self,
        tx: &Transaction,
        key: Option<CashKey>,
    ) -> io::Result<()> {
        self.directives.collect(&self.writer, tx);
        let previous = self.offset + self.block.len() as u64;
        if self.count > 0 {
            self.block.push(b'\n');
        }
        let start = self.offset + self.block.len() as u64;
        self.writer.write_transaction(tx, &mut self.block)?;
        let end = self.offset + self.block.len() as u64;
        self.count += 1;
        if let Some(key) = key {
            // Bound the size of a single random read even for very long ties.
            if let Some((last, from, to)) = self.runs.last_mut()
                && *last == key
                && end - *from <= BLOCK as u64
            {
                *to = end;
            } else {
                self.runs.push((key, start, end));
            }
        }
        // Sample ordering once. Give unordered cash more space to avoid
        // a seek per transaction when the whole statement is small.
        if self.spill.is_none()
            && (end > RANDOM_LIMIT
                || (previous < SEQUENTIAL_LIMIT
                    && end >= SEQUENTIAL_LIMIT
                    && self.runs.is_sorted()))
        {
            self.spill = Some(scratch_file()?);
        }
        if let Some(file) = &mut self.spill
            && self.block.len() >= BLOCK
        {
            file.write_all(&self.block)?;
            self.offset = end;
            self.block.clear();
            self.block.shrink_to(BLOCK * 2);
        }
        Ok(())
    }

    pub(in crate::runtime) fn write(mut self, out: &mut dyn Write) -> io::Result<()> {
        let ordered = self.runs.is_sorted();
        if let Some(file) = &mut self.spill {
            if !ordered {
                file.write_all(&self.block)?;
            }
            file.rewind()?;
        }
        self.directives.write(&self.writer, out)?;
        if ordered {
            if let Some(file) = self.spill {
                let mut reader = io::BufReader::with_capacity(BLOCK, file);
                if io::copy(&mut reader, out)? != self.offset {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
            }
            out.write_all(&self.block)?;
            return out.flush();
        }
        // The original byte offset breaks ties without a stable sort buffer.
        self.runs.sort_unstable();
        write_blocks(self.runs, out, |(_, start, end), block| {
            if let Some(file) = &mut self.spill {
                let at = block.len();
                block.resize(at + (end - start) as usize, 0);
                file.seek(SeekFrom::Start(start))?;
                file.read_exact(&mut block[at..])?;
            } else {
                block.extend_from_slice(&self.block[start as usize..end as usize]);
            }
            Ok(())
        })
    }
}
