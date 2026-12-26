//! CSV 读取实现。
//!
//! 本模块负责：
//! - 根据 [`TabularOptions`](crate::model::config::tabular_options::TabularOptions)
//!   构造 `csv` 解析器；
//! - 对输入文本做基础清洗（跳行、trim）；
//! - 产出统一的内部 `TabularData` 结构，供映射层复用。

use std::{fs::File, path::Path};

use csv::ReaderBuilder;
use log::{debug, info, warn};

use crate::{
    error::{ImporterError, ImporterResult},
    model::mapping::field_mapping::FieldMapping,
    utils::encoding::decode_file,
};

use crate::runtime::reader::tabular::{
    TabularRecordReader,
    table::{RowData, TabularData},
};

impl TabularRecordReader {
    /// 读取 CSV 文件并归一化为内部表格结构。
    ///
    /// # 参数
    /// - `path`：CSV 文件路径。
    ///
    /// # 返回值
    /// 返回解析后的 [`TabularData`](crate::runtime::reader::tabular::table::TabularData)。
    ///
    /// # 错误
    /// - 文件打开或解码失败；
    /// - CSV 语法错误且当前策略要求立即失败（严格模式或禁用 flexible）。
    pub(in crate::runtime::reader::tabular) fn read_csv_table(
        &self,
        path: &Path,
        mapping: Option<&FieldMapping>,
    ) -> ImporterResult<TabularData> {
        info!("Opening file: {}", path.display());
        let file = File::open(path)?;
        let file_size = file.metadata().map(|meta| meta.len()).unwrap_or(0);
        debug!("File size: {} bytes", file_size);

        let content = decode_file(file, &self.tabular_options.encoding)?;
        debug!("Decoded content length: {} chars", content.len());
        let source_content = content.as_str();

        // `skip_lines` 在文本层先执行，后续 csv 解析器只看到有效数据区域。
        // Preserve quoted newlines and let csv report physical source positions.
        let start = if self.skip_lines == 0 {
            0
        } else {
            content
                .match_indices('\n')
                .nth(self.skip_lines - 1)
                .map_or(content.len(), |(i, _)| i + 1)
        };
        let content = &content[start..];
        if content.trim().is_empty() {
            return Err(ImporterError::Config(format!(
                "no CSV rows after skip_header_lines={}",
                self.skip_lines
            )));
        }
        let mut csv_reader =
            self.build_csv_reader(content, self.has_header, self.tabular_options.flexible);

        let headers = if self.has_header {
            let parsed_headers = csv_reader
                .headers()?
                .iter()
                .map(|header| header.trim().to_string())
                .collect::<Vec<_>>();

            info!(
                "CSV headers ({} columns): {:?}",
                parsed_headers.len(),
                parsed_headers
            );

            parsed_headers
        } else {
            debug!("No header row, generated positional headers");
            Self::build_positional_headers()
        };

        // A wrong skip_header_lines value often still produces a syntactically valid
        // CSV header, so the ordinary parser cannot tell that it selected an
        // explanatory row.  Only invoke recovery when the configured row has no
        // exact mapping-column hit.  This keeps the existing path unchanged when
        // configuration is already correct.
        if self.has_header
            && let Some(mapping) = mapping
            && Self::has_header_mapping_columns(mapping)
            && self.xlsx_header_match_score(mapping, &headers) == 0
        {
            return self.read_csv_table_with_detected_header(source_content, mapping);
        }

        let (rows, pre_parse_errors) =
            self.parse_csv_data_rows(&mut csv_reader, self.skip_lines, self.skip_lines)?;

        Ok(TabularData {
            source_name: "CSV",
            headers,
            rows,
            pre_parse_errors,
        })
    }

    fn build_csv_reader<'a>(
        &self,
        content: &'a str,
        has_headers: bool,
        flexible: bool,
    ) -> csv::Reader<&'a [u8]> {
        let mut builder = ReaderBuilder::new();
        builder
            .delimiter(self.tabular_options.delimiter as u8)
            .quote(self.tabular_options.quote as u8)
            .flexible(flexible)
            .has_headers(has_headers);
        if let Some(comment) = self.tabular_options.comment {
            builder.comment(Some(comment as u8));
        }
        builder.from_reader(content.as_bytes())
    }

    fn parse_csv_data_rows<R: std::io::Read>(
        &self,
        csv_reader: &mut csv::Reader<R>,
        line_offset: usize,
        fallback_line_base: usize,
    ) -> ImporterResult<(Vec<RowData>, usize)> {
        let mut rows = Vec::new();
        let mut pre_parse_errors = 0usize;

        for (line_index, row_result) in csv_reader.records().enumerate() {
            // `line_index` 是从“数据起始行”计数，需还原为原文件可读行号。
            let position = match &row_result {
                Ok(row) => row.position(),
                Err(e) => e.position(),
            };
            let actual_line = position.map_or(fallback_line_base + line_index + 1, |p| {
                line_offset + p.line() as usize
            });

            match row_result {
                Ok(row) => {
                    rows.push(RowData {
                        line_no: actual_line,
                        cells: row.iter().map(|value| value.trim().to_string()).collect(),
                    });
                }
                Err(error) => {
                    pre_parse_errors += 1;
                    warn!("Line {}: CSV parse error - {}", actual_line, error);

                    // 严格模式下必须立刻失败；非严格模式仅在 flexible=true 时允许跳过坏行。
                    if self.strict_mode || !self.tabular_options.flexible {
                        return Err(ImporterError::Parse {
                            line: actual_line,
                            message: error.to_string(),
                        });
                    }
                }
            }
        }

        Ok((rows, pre_parse_errors))
    }

    /// Scan the first physical rows for a better header when the configured row
    /// does not contain any mapped column names, then parse data after that row
    /// with the original CSV strictness settings.
    fn read_csv_table_with_detected_header(
        &self,
        content: &str,
        mapping: &FieldMapping,
    ) -> ImporterResult<TabularData> {
        const HEADER_SCAN_LIMIT: usize = 80;

        // Header discovery must not be blocked by an explanatory row with a
        // different number of cells.  The original setting is applied again
        // when the selected header and data rows are parsed below.
        let mut scan_reader = self.build_csv_reader(content, false, true);
        let mut ranked_rows = Vec::new();
        let mut matching_rows = Vec::new();
        for (index, row_result) in scan_reader.records().enumerate() {
            let line = row_result
                .as_ref()
                .ok()
                .and_then(|row| row.position())
                .map_or(index + 1, |position| position.line() as usize);
            if line > HEADER_SCAN_LIMIT {
                break;
            }

            let Ok(row) = row_result else {
                continue;
            };
            let cells = row
                .iter()
                .map(|value| value.trim().to_string())
                .collect::<Vec<_>>();
            let score = self.xlsx_header_match_score(mapping, &cells);
            let non_empty = cells.iter().filter(|value| !value.is_empty()).count();
            ranked_rows.push((line, score, non_empty));
            if score > 0 {
                matching_rows.push((line, score));
            }
        }

        let selected_line = matching_rows
            .iter()
            .copied()
            .max_by_key(|(line, score)| (*score, std::cmp::Reverse(*line)))
            .map(|(line, _)| line);

        let Some(selected_line) = selected_line else {
            ranked_rows.sort_by_key(|(line, score, non_empty)| {
                (*score, *non_empty, std::cmp::Reverse(*line))
            });
            ranked_rows.reverse();
            let candidate_lines = ranked_rows
                .iter()
                .take(5)
                .map(|(line, _, _)| line.to_string())
                .collect::<Vec<_>>();
            let candidate_text = if candidate_lines.is_empty() {
                "none".to_string()
            } else {
                candidate_lines.join(", ")
            };
            let suggested_skip = ranked_rows
                .first()
                .map_or(self.skip_lines, |(line, _, _)| line.saturating_sub(1));
            return Err(ImporterError::Config(format!(
                "CSV header not found in first {HEADER_SCAN_LIMIT} lines: no row matched mapping columns; candidate rows: {candidate_text}; suggested skip_header_lines={suggested_skip}, check mapping and source file"
            )));
        };

        info!(
            "CSV header detection: configured skip_header_lines={} did not match mapping, detected row {} and using it (suggested skip_header_lines={})",
            self.skip_lines,
            selected_line,
            selected_line.saturating_sub(1)
        );

        let mut csv_reader = self.build_csv_reader(content, false, self.tabular_options.flexible);
        let headers = {
            let mut headers = None;
            let mut records = csv_reader.records();
            for (index, row_result) in records.by_ref().enumerate() {
                let position = match &row_result {
                    Ok(row) => row.position(),
                    Err(error) => error.position(),
                };
                let actual_line = position.map_or(index + 1, |p| p.line() as usize);
                if actual_line < selected_line {
                    continue;
                }

                match row_result {
                    Ok(row) if actual_line == selected_line => {
                        let parsed = row
                            .iter()
                            .map(|value| value.trim().to_string())
                            .collect::<Vec<_>>();
                        info!("CSV headers ({} columns): {:?}", parsed.len(), parsed);
                        headers = Some(parsed);
                        break;
                    }
                    Ok(_) => {}
                    Err(_) if actual_line == selected_line => break,
                    Err(_) => {}
                }
            }
            headers
        };

        let Some(headers) = headers else {
            return Err(ImporterError::Config(format!(
                "CSV header row {} could not be parsed, check source file",
                selected_line
            )));
        };

        let (rows, pre_parse_errors) =
            self.parse_csv_data_rows(&mut csv_reader, 0, selected_line)?;

        Ok(TabularData {
            source_name: "CSV",
            headers,
            rows,
            pre_parse_errors,
        })
    }
}
