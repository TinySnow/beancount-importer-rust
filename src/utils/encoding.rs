//! 文件编码读取与自动检测工具。
//!
//! 自动检测会按顺序尝试 UTF-8、GBK、GB18030、BIG5。对每种候选完整验证输入，
//! 防止开头只有英文和数字、后面才出现中文时过早选定编码。多种编码均能读通时取首个。
//!
//! 为兼容旧配置，指定 UTF-8 失败后也会尝试后备编码。指定其他编码时只按该编码读取。
//! 账单走分块解码路径，只有显式调用 [`decode_file`] 才会把全部文本收集成一个字符串。
//!
//! # 示例
//! ```rust,no_run
//! use beancount_importer_rust::utils::encoding::decode_file;
//! use std::fs::{remove_file, File, write};
//!
//! let path = std::env::temp_dir().join("beancount-importer-encoding-demo.txt");
//! write(&path, b"hello")?;
//!
//! let file = File::open(&path)?;
//! let content = decode_file(file, "UTF-8")?;
//! assert_eq!(content, "hello");
//!
//! remove_file(path)?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use crate::error::{ImporterError, ImporterResult};
use encoding_rs::{Decoder, DecoderResult, Encoding, UTF_8};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read, Seek},
};

/// 从当前文件位置读取并返回全部文本。非法字节不能被替代字符悄悄写入账本。
pub fn decode_file(file: File, name: &str) -> ImporterResult<String> {
    let mut text = String::new();
    Decoded::open(&file, name)?.read_to_string(&mut text)?;
    Ok(text)
}

/// 固定大小的解码缓冲。自动模式先验证全文，避免读到文件末尾才换编码、重复发送记录。
/// 为 CSV 提供 UTF-8 字节流。输入缓冲记录源文件字节，输出缓冲记录解码后字节，
/// 两边的偏移量不能直接互换。
pub(crate) struct Decoded<'a> {
    file: BufReader<&'a File>,
    decoder: Decoder,
    bytes: Box<[u8; 16384]>,
    start: usize,
    end: usize,
    done: bool,
    /// 相对最近一次重置已交给调用方的 UTF-8 字节数，可能比 CSV 已解析的位置更靠前。
    consumed: u64,
}

impl<'a> Decoded<'a> {
    /// 按编码名建立解码器。探测时把解码结果直接丢弃，每次尝试后都回到原始起点。
    /// 只有编码不合法才值得换候选，磁盘等读取错误要立即返回。
    pub(crate) fn open(mut file: &'a File, name: &str) -> ImporterResult<Self> {
        let start = file.stream_position()?;
        let label = name.trim().to_ascii_uppercase();
        let make = |encoding: &'static Encoding| Self {
            file: BufReader::new(file),
            decoder: if encoding == UTF_8 {
                encoding.new_decoder_with_bom_removal()
            } else {
                encoding.new_decoder()
            },
            bytes: Box::new([0; 16384]),
            start: 0,
            end: 0,
            done: false,
            consumed: 0,
        };
        if !matches!(label.as_str(), "AUTO" | "UTF-8" | "UTF8") {
            return Encoding::for_label(label.as_bytes())
                .map(make)
                .ok_or_else(|| {
                    ImporterError::Config(format!("unknown tabular_options.encoding '{name}'"))
                });
        }
        for encoding in [
            UTF_8,
            encoding_rs::GBK,
            encoding_rs::GB18030,
            encoding_rs::BIG5,
        ] {
            let result = io::copy(&mut make(encoding), &mut io::sink());
            file.seek(io::SeekFrom::Start(start))?;
            match result {
                Ok(_) => return Ok(make(encoding)),
                Err(e) if e.kind() != io::ErrorKind::InvalidData => return Err(e.into()),
                _ if encoding == UTF_8 && label != "AUTO" => {
                    log::warn!("stage=decode encoding=UTF-8 invalid, detecting legacy encoding")
                }
                _ => {}
            }
        }
        Err(ImporterError::Config(format!(
            "cannot decode input with encoding '{name}', check tabular_options.encoding"
        )))
    }

    /// 重新定义解析器的字节零点，例如跳完账单说明行后。文件游标和解码器状态不变。
    pub(crate) fn reset_offset(&mut self) -> &mut Self {
        self.consumed = 0;
        self
    }

    /// 在最近交出的缓冲中查看边界前一字节，用于修正 CSV 的 CRLF 行号。
    /// 解析器可能提前多读了一段，因此先扣掉预读字节。缓冲已覆盖时返回空。
    pub(crate) fn byte_before(&self, offset: u64) -> Option<u8> {
        let ahead = self.consumed.checked_sub(offset)? as usize;
        self.start.checked_sub(ahead + 1).map(|i| self.bytes[i])
    }

    /// 为重新扫描表头回到文件开头，沿用已选编码，清空上次未解完的字节和偏移。
    pub(crate) fn restart(&mut self) -> io::Result<()> {
        self.file.rewind()?;
        self.decoder = self.decoder.encoding().new_decoder();
        self.start = 0;
        self.end = 0;
        self.done = false;
        self.consumed = 0;
        Ok(())
    }
}

impl BufRead for Decoded<'_> {
    /// 持续解码直到能交出字节或确实到达文件末尾。多字节字符跨块时可能暂时没有输出，
    /// 最后一块也要通知解码器收尾，才能发现文件末尾被截断的字符。
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        while self.start == self.end && !self.done {
            let input = self.file.fill_buf()?;
            let last = input.is_empty();
            let (result, read, written) =
                self.decoder
                    .decode_to_utf8_without_replacement(input, &mut self.bytes[..], last);
            if matches!(result, DecoderResult::Malformed(..)) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "stage=decode invalid input, check tabular_options.encoding",
                ));
            }
            self.file.consume(read);
            self.done = last && result == DecoderResult::InputEmpty;
            self.start = 0;
            self.end = written;
        }
        Ok(&self.bytes[self.start..self.end])
    }

    /// 仅推进解码后的可读窗口，输入文件的消耗量已由解码器单独报告。
    fn consume(&mut self, n: usize) {
        self.start += n;
        self.consumed += n as u64;
    }
}

impl Read for Decoded<'_> {
    /// 让普通读取和按行读取共用同一位置计数，防止混用时偏移漂移。
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = self.fill_buf()?.read(out)?;
        self.consume(n);
        Ok(n)
    }
}
