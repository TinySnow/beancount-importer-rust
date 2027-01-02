//! Beancount 写出器实现。
//!
//! 两种入口共用单笔渲染和指令汇总。
//!
//! - [`BeancountWriter::write`] 接受已结算的交易切片，检查后按给定顺序直接写出。
//! - 命令行一次只拿到一笔交易，先把正文暂存到 `Ledger`。等最后一行也成功后，
//!   才知道最早交易日、全部账户和商品，也才能安全地输出文件头与正文。
//!
//! 大账单可能有两种临时文件。系统临时目录里的文件只存正文，便于重新排序。
//! 目标旁的 `.importing` 由运行时管理，包含最终账本，用于同步后替换原文件。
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
    /// 先检查配置和待结算的分拆，再写可选的开户指令、商品声明和交易。
    /// 保留调用者给出的交易顺序，不会自动加载历史持仓。写入失败时目标可能
    /// 已经接收了部分字节，不能假设重试整批是安全的。
    ///
    /// # 参数
    /// - `transactions`：待写出的交易切片；
    /// - `writer`：输出目标（文件、内存缓冲区等）。
    ///
    /// # 返回值
    /// - `Ok(())`：全部写出成功；
    /// - `Err(std::io::Error)` 表示参数无效、分拆未结算或底层写入与刷新失败。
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
            // 在输出第一条指令前检查全部分拆。只有原始占位行时还不知道新份额的真实成本。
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

/// 目标块大小为 64 KiB，在一笔交易结束后才检查，因此单笔长文本可以超过它。
const BLOCK: usize = 64 * 1024;
/// 正文首次跨过 1 MiB 且目前有序时转用临时文件。
const SEQUENTIAL_LIMIT: u64 = 1024 * 1024;
/// 已发现乱序的正文可先保留在内存，超过 16 MiB 后也要转存。
const RANDOM_LIMIT: u64 = 16 * 1024 * 1024;

/// 独占创建可回读的正文暂存文件，写入前就安排清理。
///
/// Unix 先移除目录项，进程仍可通过打开的句柄读写。Windows 使用独占访问和关闭删除。
/// 正文没有加密，处理敏感账单时要留意系统临时目录的权限和可用空间。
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
    // 随机名称只用于减少碰撞。能否安全使用这个路径由 create_new 决定，只对重名重试。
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

/// 按完整交易或连续交易段分块，段间补一个空行。处理短写交给 `write_all`，
/// 遇到无法恢复的错误立即返回，不在释放缓冲时重放可能已被接收的字节。
/// 末块写完还要检查刷新结果，延迟的输出错误可能到这时才出现。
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

/// 单项任务的暂存账本。证券已按成交顺序结算，无须再次排序。现金流只记排序键和
/// 正文中的字节范围，交易渲染完就能释放原对象。指令不计入这些偏移。
pub(in crate::runtime) struct Ledger {
    writer: BeancountWriter,
    directives: Directives,
    /// 需要转存时才打开。此前 block 保存全部正文，此后只保存尚未写入的尾部。
    spill: Option<File>,
    block: Vec<u8>,
    /// 已转存的字节数。与内存尾部长度相加得到下一次追加前的绝对偏移。
    offset: u64,
    /// 现金流排序键、起点、终点，范围左闭右开。相邻同键且不太长的交易共用一个范围。
    runs: Vec<(CashKey, u64, u64)>,
    /// 成功渲染的交易笔数，一段可以含多笔，所以不能用范围数代替。
    pub(in crate::runtime) count: usize,
}

impl Ledger {
    /// 为当前任务创建空账本。暂不分配磁盘空间，也不触碰最终输出。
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

    /// 汇总本笔所需指令并追加正文。现金流带源排序键，证券传空。
    /// 任何渲染或转存错误都意味着账本可能不完整，调用者应放弃本次输出。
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
        // 起点跳过前一笔与本笔之间的空行。重排后的段间空行由 write_blocks 统一补。
        let start = self.offset + self.block.len() as u64;
        self.writer.write_transaction(tx, &mut self.block)?;
        let end = self.offset + self.block.len() as u64;
        self.count += 1;
        if let Some(key) = key {
            // 合并后段内原有空行仍在。即使键一直相同，也在交易边界分段，避免一次随机读过大。
            if let Some((last, from, to)) = self.runs.last_mut()
                && *last == key
                && end - *from <= BLOCK as u64
            {
                *to = end;
            } else {
                self.runs.push((key, start, end));
            }
        }
        // 只在首次跨过较小阈值时判断一次顺序，避免每笔都扫描已有的键。
        // 乱序的小账单留在内存中可减少随机定位。后面仍可能出现更早的交易。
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

    /// 消耗暂存账本，先写汇总指令，再按最终顺序回读正文并刷新输出流。
    /// 即使转存时有序，末尾新来的现金流也可能改变顺序，因此需要再次检查。
    pub(in crate::runtime) fn write(mut self, out: &mut dyn Write) -> io::Result<()> {
        let ordered = self.runs.is_sorted();
        if let Some(file) = &mut self.spill {
            // 乱序时任一段都可能跨过内存和文件的边界，先把尾部也写入文件便于统一定位。
            // 有序时顺着复制文件再追加内存尾部就够了。
            if !ordered {
                file.write_all(&self.block)?;
            }
            file.rewind()?;
        }
        self.directives.write(&self.writer, out)?;
        if ordered {
            if let Some(file) = self.spill {
                let mut reader = io::BufReader::with_capacity(BLOCK, file);
                // 复制遇到提前结束的文件也可能返回成功，用已记录的长度识别正文截断。
                if io::copy(&mut reader, out)? != self.offset {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
            }
            out.write_all(&self.block)?;
            return out.flush();
        }
        // 元组先按业务键比较，再按原始字节起点比较。同键的不同段仍保持最初的输入顺序。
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
