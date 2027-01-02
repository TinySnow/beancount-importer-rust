//! Keep physical line numbers through preambles and quoted multiline records.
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

// CSV stops on CR, with the LF still pending. Its reported position thus
// belongs to the previous physical line. Inspect the boundary before refill.
fn line(reader: &csv::Reader<&mut Decoded<'_>>) -> usize {
    let pos = reader.position();
    pos.line() as usize + usize::from(reader.get_ref().byte_before(pos.byte()) == Some(b'\r'))
}

impl TabularRecordReader {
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
                // Preamble rows may have arbitrary widths. Restart the strict reader
                // at the selected record, not at the first preamble row.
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
                    if score > high {
                        high = score;
                        best = Some((pos, physical));
                        if high == usize::MAX {
                            break;
                        }
                    }
                }
                let Some((pos, physical)) = best else {
                    candidates.sort_unstable_by(|a, b| b.cmp(a));
                    let lines: Vec<_> = candidates.iter().take(5).map(|(_, line)| line.0).collect();
                    let suggested = lines.first().map_or(skip, |n| *n - 1);
                    return Err(ImporterError::Config(format!(
                        "CSV header not found in first 80 lines, candidate rows: {lines:?}, suggested skip_header_lines={suggested}, check mapping and delimiter"
                    )));
                };
                skip = pos.line() as usize - 1;
                offset = pos.byte();
                log::info!(
                    "stage=header detected row {physical} suggested skip_header_lines={}",
                    physical - 1
                );
                drop(scan);
                content.restart()?;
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
        // In the old balance layout a missing final channel is legitimate,
        // including when the embedded provider defaults to fixed-width CSV.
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
        // Reuse both the parser record and the trimmed cells. Flexible rows
        // must shrink too, so a short row never inherits a previous value.
        let read = |row: &mut RowData| {
            row.line_no = skip + line(&reader);
            if !reader
                .read_record(&mut record)
                .map_err(|error| ImporterError::Parse {
                    line: row.line_no,
                    message: format!("stage=csv {error}"),
                })?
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
