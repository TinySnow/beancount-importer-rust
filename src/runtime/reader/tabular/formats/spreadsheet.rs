//! 只导入第一张工作表。XLSX、XLSM 和 XLSB 按单元格坐标拼行，旧版 XLS 读取整张表。
//!
//! 工作簿里声明的范围可能过期，空单元格也可能完全不出现在文件里。定位数据时
//! 以实际坐标为准。例如 B、D 两列有值，中间的 C 仍应占一个空位置，不能把 D 左移。
//! 共享字符串由工作簿持有，逐行读取也可能占用这部分内存。

use std::{fs::File, io::BufReader, ops::Range, path::Path};

use calamine::{Cell, Data, DataRef, Reader, Sheets, open_workbook_auto};
use log::info;

use crate::{
    error::{ImporterError, ImporterResult},
    model::mapping::field_mapping::FieldMapping,
    utils::time::format_excel_datetime_serial,
};

use crate::runtime::reader::tabular::{Emit, RowData, TabularRecordReader};

type Workbook = Sheets<BufReader<File>>;

/// 将不同工作簿读取器的错误统一标明为首表读取失败，保留底层原因。
fn sheet_error(error: impl std::fmt::Display) -> ImporterError {
    ImporterError::Config(format!("cannot read first worksheet: {error}"))
}

/// 统一两种单元格读取接口。只排除真正的空单元格，显式存储的空文本仍参与范围计算。
fn cells<'a>(
    book: &'a mut Workbook,
    name: &str,
) -> ImporterResult<impl Iterator<Item = ImporterResult<Cell<DataRef<'a>>>> + 'a> {
    let mut next: Box<dyn FnMut() -> ImporterResult<Option<Cell<DataRef<'a>>>> + 'a> = match book {
        Sheets::Xlsx(sheet) => {
            let mut reader = sheet.worksheet_cells_reader(name).map_err(sheet_error)?;
            Box::new(move || reader.next_cell().map_err(sheet_error))
        }
        Sheets::Xlsb(sheet) => {
            let mut reader = sheet.worksheet_cells_reader(name).map_err(sheet_error)?;
            Box::new(move || reader.next_cell().map_err(sheet_error))
        }
        _ => return Err(sheet_error("unsupported cell reader")),
    };
    Ok(std::iter::from_fn(move || next().transpose())
        .filter(|cell| !matches!(cell, Ok(c) if c.get_value() == &DataRef::Empty)))
}

/// 逐行还原单元格，保留原始行号。`bounds` 指定列起点与最小宽度，允许后面的行扩列。
/// 旧版整表接口已经补好空列，直接沿用它给出的范围和起始行。
fn sheet_rows<'a>(
    book: &'a mut Workbook,
    name: &str,
    bounds: Range<usize>,
) -> ImporterResult<Box<dyn Iterator<Item = ImporterResult<RowData>> + 'a>> {
    if !matches!(book, Sheets::Xlsx(_) | Sheets::Xlsb(_)) {
        let range = book.worksheet_range(name).map_err(sheet_error)?;
        let first = range.start().map_or(1, |(row, _)| row as usize + 1);
        return Ok(Box::new((0..range.height()).map(move |i| {
            Ok(RowData {
                line_no: first + i,
                cells: range[i]
                    .iter()
                    .map(TabularRecordReader::normalize_spreadsheet_cell)
                    .collect(),
            })
        })));
    }
    // 首次读到结尾时 calamine 已消费结束标签。用 fuse 保证后续探测不会再进入解析器。
    let mut cells = cells(book, name)?.fuse().peekable();
    let mut previous = 0;
    Ok(Box::new(std::iter::from_fn(move || {
        let mut row = RowData {
            line_no: 0,
            cells: Vec::new(),
        };
        // 仅取当前物理行的单元格，下一行的首格留到下次迭代。读取错误也必须继续向上传递。
        while let Some(cell) = cells.next_if(|cell| {
            row.line_no == 0
                || cell
                    .as_ref()
                    .is_ok_and(|c| c.get_position().0 as usize + 1 == row.line_no)
        }) {
            let cell = match cell {
                Ok(cell) => cell,
                Err(e) => return Some(Err(e)),
            };
            let (r, c) = cell.get_position();
            let line = r as usize + 1;
            if line <= previous || c >= 16384 || (c as usize) < bounds.start {
                return Some(Err(sheet_error(format!(
                    "invalid cell position at line {line}"
                ))));
            }
            row.line_no = line;
            // 工作表坐标从零开始。扣掉统一起点后再填空格，确保各行同一列始终落到相同下标。
            let col = c as usize - bounds.start;
            if row.cells.len() <= col {
                row.cells.resize_with(col + 1, String::new);
            }
            row.cells[col] = match cell.get_value() {
                DataRef::SharedString(v) => TabularRecordReader::normalize_text(v),
                DataRef::String(v) => TabularRecordReader::normalize_text(v),
                value => TabularRecordReader::normalize_spreadsheet_cell(&value.clone().into()),
            };
        }
        if row.line_no == 0 {
            return None;
        }
        previous = row.line_no;
        if bounds.len() > row.cells.len() {
            row.cells.resize_with(bounds.len(), String::new);
        }
        Some(Ok(row))
    })))
}

impl TabularRecordReader {
    /// 将首张工作表逐行交给映射层，保留工作表原始行号。
    pub(in crate::runtime::reader::tabular) fn read_spreadsheet(
        &self,
        path: &Path,
        mapping: Option<&FieldMapping>,
        emit: &mut Emit<'_>,
    ) -> ImporterResult<()> {
        // 有些券商给制表符分隔的文本加上 .xls 后缀。只在配置也指定制表符且开头像文本时
        // 转给 CSV 读取器，排除带零字节或 ZIP 文件头的工作簿。
        if self.tabular_options.delimiter == '\t'
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("xls"))
        {
            use std::io::BufRead;
            let mut reader = BufReader::new(File::open(path)?);
            let head = reader
                .fill_buf()?
                .split(|&b| b == b'\n')
                .next()
                .unwrap_or_default();
            if head.contains(&b'\t') && !head.contains(&0) && !head.starts_with(b"PK") {
                info!("stage=header format=tsv extension=xls");
                return self.read_csv(path, mapping, emit);
            }
        }
        let mut workbook = open_workbook_auto(path).map_err(|e| ImporterError::Config(format!(
            "Failed to open spreadsheet file: {e}. For text .xls exports check delimiter and encoding, or save as .xlsx"
        )))?;
        let name = workbook
            .sheet_names()
            .into_iter()
            .next()
            .ok_or_else(|| ImporterError::Config("spreadsheet has no worksheets".into()))?;
        // 按位置取列和完整比对旧表头都依赖全表实际宽度，末行也可能首次出现最右一列。
        // 普通具名列直接按绝对位置读，省去一次完整扫描。
        let mut bounds = 0..0;
        if (!self.has_header || matches!(self.preset.as_deref(), Some("alipay" | "ccb")))
            && matches!(workbook, Sheets::Xlsx(_) | Sheets::Xlsb(_))
        {
            bounds.start = usize::MAX;
            for cell in cells(&mut workbook, &name)? {
                let col = cell?.get_position().1 as usize;
                if col >= 16384 {
                    return Err(sheet_error("column outside Excel range"));
                }
                bounds.start = bounds.start.min(col);
                bounds.end = bounds.end.max(col + 1);
            }
        }
        let mut rows = sheet_rows(&mut workbook, &name, bounds.clone())?;
        let mut first = None;
        let mut skip = self.skip_lines;
        let mut headers = Vec::new();
        if self.has_header {
            let search = mapping.filter(|m| Self::has_header_mapping_columns(m));
            let full = search.map_or(1, |m| Self::header_columns(m).count());
            let mut high = 0;
            let mut last = 0;
            // 银行可能缩短了说明区，配置跳过位置前面的表头也要参与。这里相对首个读取到的行计数，
            // 日志与行错误仍使用工作表中的原始行号。
            for row in rows.by_ref() {
                let row = row?;
                let i = row.line_no - *first.get_or_insert(row.line_no);
                last = i;
                if i > self.skip_lines && high == full {
                    break;
                }
                let score = search.map_or(usize::from(i == self.skip_lines), |m| {
                    self.header_score(m, &row.cells)
                });
                // 同分优先配置位置，否则保留先出现的候选。全命中且已看到配置位置后可以停止。
                if score > high || (score == high && i == self.skip_lines) {
                    skip = i;
                    high = score;
                    headers = row.cells;
                }
                if high == usize::MAX || (i >= self.skip_lines && high == full) {
                    break;
                }
            }
            if high == 0 {
                return Err(ImporterError::Config(if search.is_some() {
                    format!(
                        "no matching header in first worksheet, check mapping and skip_header_lines={skip}"
                    )
                } else {
                    format!("no worksheet header after skip_header_lines={skip}")
                }));
            }
            info!(
                "stage=header format=excel line={} columns={}",
                first.unwrap_or(1) + skip,
                headers.len()
            );
            // 如果为了比较候选已越过最终表头，重开迭代器找回其后的数据。
            // 前一遍没有执行回调，每条数据只会入账一次。
            if last != skip {
                drop(rows);
                rows = sheet_rows(&mut workbook, &name, bounds)?;
            }
            skip += 1;
        } else {
            headers = Self::build_positional_headers();
        }
        let mut rows = rows.filter(move |row| match row {
            Ok(row) => row.line_no - *first.get_or_insert(row.line_no) >= skip,
            Err(_) => true,
        });
        self.map_rows(
            "XLSX",
            &headers,
            mapping,
            |row| {
                let Some(next) = rows.next() else {
                    return Ok(false);
                };
                *row = next?;
                Ok(true)
            },
            emit,
        )
    }

    /// 去除文本两端空白，尝试将科学计数法书写的整数展开，普通字符串保留原内容。
    fn normalize_text(value: &str) -> String {
        let trimmed = value.trim();
        // XLSX 中将大整数存为文本时可能以科学计数法写出
        // （如 "2.40599E+11"），此处还原为完整整数格式。
        Self::normalize_scientific_integer_string(trimmed).unwrap_or_else(|| trimmed.to_owned())
    }

    /// 只改写能解析为整数的科学计数文本。带小数的价格等交给字段自己的解析规则。
    fn normalize_scientific_integer_string(s: &str) -> Option<String> {
        if !s.contains(['E', 'e']) {
            return None;
        }
        let value = rust_decimal::Decimal::from_scientific(s).ok()?;
        value
            .fract()
            .is_zero()
            .then(|| value.normalize().to_string())
    }

    /// 规范化电子表格单元格文本。
    ///
    /// 对日期时间序列值会先转为可读字符串，避免后续映射阶段再感知底层类型。
    /// 对整数型浮点值（如 11 位以上的产品账号）会用精确整数格式写出，
    /// 避免默认 Display 产生的科学计数法导致精度丢失。
    fn normalize_spreadsheet_cell(cell: &Data) -> String {
        match cell {
            Data::DateTime(datetime) => format_excel_datetime_serial(datetime.as_f64()),
            Data::DateTimeIso(value) | Data::DurationIso(value) | Data::String(value) => {
                Self::normalize_text(value)
            }
            Data::Float(value) => {
                let value = *value;
                // 对无小数部分的有限浮点数按整数写出，避免“产品账号”等
                // 大整数被 calamine 的默认 Display 以科学计数法截断。
                if value.fract() == 0.0 && value.is_finite() {
                    format!("{:.0}", value)
                } else {
                    value.to_string()
                }
            }
            Data::Int(value) => value.to_string(),
            _ => cell.to_string().trim().to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use calamine::Data;

    use super::TabularRecordReader;

    /// 大整数单元格按普通十进制输出，便于保留编号。
    #[test]
    fn large_integer_float_formatted_without_scientific_notation() {
        // 模拟产品账号/订单号等 12 位整数值
        let cell = Data::Float(240599141221.0);
        let result = TabularRecordReader::normalize_spreadsheet_cell(&cell);
        assert_eq!(result, "240599141221");

        // 更小的整数不受影响
        let cell = Data::Float(100.0);
        let result = TabularRecordReader::normalize_spreadsheet_cell(&cell);
        assert_eq!(result, "100");
    }

    /// 价格等有小数的浮点值不能被整数路径截断。
    #[test]
    fn fraction_float_keeps_decimal() {
        let cell = Data::Float(3.25);
        let result = TabularRecordReader::normalize_spreadsheet_cell(&cell);
        assert_eq!(result, "3.25");
    }

    /// 科学计数法表示的整数文本应展开。
    #[test]
    fn string_scientific_notation_integer_normalized() {
        let cell = Data::String("2.40599E+11".to_string());
        let result = TabularRecordReader::normalize_spreadsheet_cell(&cell);
        assert_eq!(result, "240599000000");
    }

    /// 普通文本不应经过数字重写。
    #[test]
    fn string_without_scientific_notation_passes_through() {
        let cell = Data::String("240599141221".to_string());
        let result = TabularRecordReader::normalize_spreadsheet_cell(&cell);
        assert_eq!(result, "240599141221");
    }

    /// 科学计数法带非零小数时保留原文。
    #[test]
    fn string_scientific_fraction_passes_through() {
        let cell = Data::String("1.5E+2".to_string());
        let result = TabularRecordReader::normalize_spreadsheet_cell(&cell);
        assert_eq!(result, "150");
    }
}
