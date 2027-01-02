//! CSV 要同时追踪物理行号、逻辑记录和解码后的字节位置。
//!
//! 例如一条带换行的引号备注只生成一笔交易，却占用两行。错误定位取记录开始的位置。
//! 对 GBK 等输入，表头扫描得到的字节偏移属于解码后的文本，不能直接拿去定位原文件。
use std::{
    fs::File,
    io::{self, BufRead, Read},
    path::Path,
};

use crate::{
    error::{ImporterError, ImporterResult},
    model::mapping::field_mapping::FieldMapping,
    runtime::reader::tabular::{Emit, RowData, TabularRecordReader, legacy::Layout},
    utils::encoding::Decoded,
};

/// CSV 解析器读到回车就可能交出记录，此时换行符还没消费。
/// 检查当前位置前一字节，补上 CRLF 边界处尚未计入的物理行。
fn line(reader: &csv::Reader<&mut Decoded<'_>>) -> usize {
    let pos = reader.position();
    pos.line() as usize + usize::from(reader.get_ref().byte_before(pos.byte()) == Some(b'\r'))
}

impl TabularRecordReader {
    /// 跳过配置的说明行并尝试读表头。完全没有映射列命中时，从头扫描前 80 个物理行内
    /// 开始的记录。选择表头后恢复配置的列宽策略，只把真正的数据行交给映射器。
    pub(in crate::runtime::reader::tabular) fn read_csv(
        &self,
        path: &Path,
        mapping: Option<&FieldMapping>,
        emit: &mut Emit<'_>,
    ) -> ImporterResult<()> {
        let file = File::open(path)?;
        let mut content = Decoded::open(&file, &self.tabular_options.encoding)?;
        let opts = &self.tabular_options;
        let mut builder = csv::ReaderBuilder::new();
        builder
            .delimiter(opts.delimiter as u8)
            .quote(opts.quote as u8)
            .comment(opts.comment.map(|ch| ch as u8))
            .has_headers(self.has_header)
            .flexible(opts.flexible);

        let mut skip = self.skip_lines;
        let mut offset = 0;
        // 说明行可以含任意分隔符，先按物理换行跳过，不让它们决定 CSV 的预期列宽。
        for _ in 0..skip {
            let len = content.skip_until(b'\n')?;
            offset += len as u64;
            if len == 0 {
                break;
            }
        }
        let mut reader = builder.from_reader(content.reset_offset());
        let cells =
            |row: &csv::StringRecord| row.iter().map(|v| v.trim().to_owned()).collect::<Vec<_>>();
        let headers = if self.has_header {
            let mut headers = cells(reader.headers()?);
            if let Some(mapping) = mapping.filter(|m| Self::has_header_mapping_columns(m))
                && self.header_score(mapping, &headers) == 0
            {
                // 恢复扫描临时允许行宽不同，把每条记录都当作表头候选。此处不发送任何业务回调。
                drop(reader);
                content.restart()?;
                let mut scan = builder
                    .flexible(true)
                    .has_headers(false)
                    .from_reader(content.reset_offset());
                let mut best = None;
                let mut high = 0;
                let mut candidates = Vec::new();
                let mut row = csv::StringRecord::new();
                loop {
                    let physical = line(&scan);
                    let pos = scan.position().clone();
                    if physical > 80 || !scan.read_record(&mut row)? {
                        break;
                    }
                    candidates.push((
                        row.iter().filter(|c| !c.trim().is_empty()).count(),
                        std::cmp::Reverse(physical),
                    ));
                    let score = self.header_score(mapping, &cells(&row));
                    // 只有更高分才能取代已有候选，同分时保留最早一行。完整旧模板可直接结束扫描。
                    if score > high {
                        high = score;
                        best = Some((pos, physical));
                        if high == usize::MAX {
                            break;
                        }
                    }
                }
                let Some((pos, physical)) = best else {
                    // 没找到时只给出非空列较多的几处行号，不在诊断中打印可能含有账单内容的候选行。
                    candidates.sort_unstable_by(|a, b| b.cmp(a));
                    let lines: Vec<_> = candidates.iter().take(5).map(|(_, line)| line.0).collect();
                    let suggested = lines.first().map_or(skip, |n| *n - 1);
                    return Err(ImporterError::Config(format!(
                        "CSV header not found in first 80 lines, candidate rows: {lines:?}, suggested skip_header_lines={suggested}, check mapping and delimiter"
                    )));
                };
                // pos 记录 CSV 重新起读的边界。日志建议使用修正后的物理行号，
                // 下方新解析器仍从原字节边界开始，两者在 CRLF 文件中可能差一行。
                skip = pos.line() as usize - 1;
                offset = pos.byte();
                log::info!(
                    "stage=header detected row {physical} suggested skip_header_lines={}",
                    physical - 1
                );
                drop(scan);
                content.restart()?;
                // 从头按同一编码解码并丢弃表头前的文本，确保多字节字符不会被从中截断。
                io::copy(&mut content.by_ref().take(offset), &mut io::sink())?;
                reader = builder
                    .flexible(opts.flexible)
                    .has_headers(true)
                    .from_reader(content.reset_offset());
                headers = cells(reader.headers()?);
            }
            log::info!(
                "stage=header format=csv skip_header_lines={skip} columns={}",
                headers.len()
            );
            headers
        } else {
            Self::build_positional_headers()
        };
        // 旧资金流水允许缺最后的资金渠道。先放宽解析器，再由映射层逐行检查具体宽度。
        if !opts.flexible
            && Layout::detect(self.preset.as_deref(), &headers) == Some(Layout::AlipayFlow)
        {
            drop(reader);
            content.restart()?;
            io::copy(&mut content.by_ref().take(offset), &mut io::sink())?;
            reader = builder
                .flexible(true)
                .has_headers(true)
                .from_reader(content.reset_offset());
            reader.headers()?;
        }
        let mut record = csv::StringRecord::new();
        // 跨行复用缓冲。遇到更短的一行也要缩容到实际列数，否则上一行的尾值会串到下一笔。
        let read = |row: &mut RowData| {
            row.line_no = skip + line(&reader);
            if !reader
                .read_record(&mut record)
                .map_err(|error| ImporterError::Csv(error).at_row("csv", row.line_no))?
            {
                return Ok(false);
            }
            row.cells.resize_with(record.len(), String::new);
            for (cell, raw) in row.cells.iter_mut().zip(&record) {
                cell.clear();
                cell.push_str(raw.trim());
            }
            Ok(true)
        };
        self.map_rows("CSV", &headers, mapping, read, emit)
    }
}
