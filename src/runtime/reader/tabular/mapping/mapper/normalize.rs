//! 单元格文本规范化工具。
//!
//! Excel 常用 `="00123"` 保留前导零。这里只剥掉文本字面量的外壳并还原成对双引号。
//! 普通编号不转成数字，其他以等号开头的表达式也不会在导入时执行。

/// 规范化单元格文本。
///
/// 目前除了常规 `trim` 外，还会展开 Excel 的 `="literal"` 形式。
pub(crate) fn normalize_cell_value(value: &str) -> String {
    let trimmed = value.trim();
    strip_excel_quoted_literal(trimmed).unwrap_or_else(|| trimmed.to_string())
}

/// 尝试展开 Excel 导出中的 `="literal"` 字面量包裹格式。
///
/// 返回 `Some` 表示成功展开；`None` 表示输入不是该模式。
fn strip_excel_quoted_literal(value: &str) -> Option<String> {
    let literal = value
        .strip_prefix('=')?
        .trim()
        .strip_prefix('"')?
        .strip_suffix('"')?;
    Some(literal.replace("\"\"", "\""))
}
