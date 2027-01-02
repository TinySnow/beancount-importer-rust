//! 输出设置分为全局有效值和供应商逐项覆盖值。
//!
//! 假如全局要求开立账户，而当前供应商明确写了 `false`，应关闭该功能。
//! 如果供应商没写才沿用全局值。先保留“未填写”这个状态，再合并，能避免默认值掩盖用户选择。
use crate::error::{ImporterError, ImporterResult};
use serde::{Deserialize, Serialize};

/// 供应商 YAML 中的 `output`。所有未提供的字段都保留为空，等待调用 [`Self::resolve`]。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputOverrides {
    /// 交易标题使用的日期格式，仅支持日期部分。
    pub date_format: Option<String>,
    /// 最少显示的小数位，零也能覆盖全局值。
    pub decimal_places: Option<u32>,
    /// 写到账本中的账户前缀，库存按相同的最终名称查找。
    pub account_prefix: Option<String>,
    /// 是否输出本次出现的账户声明。
    pub emit_open_directives: Option<bool>,
    /// 开户及商品声明共用的日期，最终未设置时取最早的交易日。
    pub open_date: Option<String>,
    /// 账户成本匹配方式。导入器自行匹配时仅支持 FIFO。
    pub booking_method: Option<String>,
}

impl OutputOverrides {
    /// 按字段选择供应商值或全局值，不修改两份原配置。合并完成后还需校验最终结果。
    pub fn resolve(&self, global: &OutputConfig) -> OutputConfig {
        OutputConfig {
            date_format: self
                .date_format
                .clone()
                .unwrap_or_else(|| global.date_format.clone()),
            decimal_places: self.decimal_places.unwrap_or(global.decimal_places),
            emit_open_directives: self
                .emit_open_directives
                .unwrap_or(global.emit_open_directives),
            account_prefix: self
                .account_prefix
                .clone()
                .or_else(|| global.account_prefix.clone()),
            open_date: self.open_date.clone().or_else(|| global.open_date.clone()),
            booking_method: self
                .booking_method
                .clone()
                .or_else(|| global.booking_method.clone()),
        }
    }
}

/// 供写出器和库存处理共用的最终设置。日期默认按年、月、日输出，不自动写开户指令。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OutputConfig {
    /// 交易写出时使用的日期格式。
    pub date_format: String,

    /// 过账金额至少显示的小数位数，允许 0 到 28。超出的有效小数继续保留。
    pub decimal_places: u32,

    /// 可选账户前缀。
    ///
    /// 常用于将同一份映射输出到不同账本命名空间。
    pub account_prefix: Option<String>,

    /// 是否为当前输出中的所有账户写出 `open` 指令。
    pub emit_open_directives: bool,

    /// 可选 `open` 日期，格式为 `%Y-%m-%d`。
    /// 若未配置且启用 `emit_open_directives`，则使用最早交易日期。
    pub open_date: Option<String>,

    /// 可选库存账户 lot 匹配方法（用于 `open` 指令）。
    ///
    /// 示例值：`STRICT`、`FIFO`、`LIFO`、`AVERAGE`、`NONE`。
    /// 若配置，writer 会为含非货币持仓的账户输出：
    /// `YYYY-MM-DD open <Account> "<BookingMethod>"`。
    pub booking_method: Option<String>,
}

impl Default for OutputConfig {
    /// 创建输出配置默认实例。
    fn default() -> Self {
        Self {
            date_format: "%Y-%m-%d".into(),
            decimal_places: 2,
            account_prefix: None,
            emit_open_directives: false,
            open_date: None,
            booking_method: None,
        }
    }
}

impl OutputConfig {
    /// 仅在账户不属于前缀指定的层级时添加前缀。以冒号为边界，避免把相似名称误作子账户。
    /// 库存结算和最终写出都可能调用它，重复处理同一个账户必须得到相同结果。
    pub(crate) fn render_account<'a>(&self, account: &'a str) -> std::borrow::Cow<'a, str> {
        if let Some(prefix) = &self.account_prefix
            && account != prefix
            && !account
                .strip_prefix(prefix)
                .is_some_and(|tail| tail.starts_with(':'))
        {
            return format!("{prefix}:{account}").into();
        }
        account.into()
    }

    /// 检查小数位、纯日期格式、开户日和允许的成本方法。
    /// 这里认可的输出方法也包括交给 Beancount 处理的方法。历史回放的限制由预检另查。
    pub fn validate(&self) -> ImporterResult<()> {
        if self.decimal_places > 28 {
            return Err(ImporterError::Config(
                "output.decimal_places must be 0..=28".into(),
            ));
        }
        use std::fmt::Write;
        // 用不带时间的日期实际格式化一次，提前发现需要时分秒等当前交易日期无法提供的参数。
        let format = self.date_format.trim().trim_matches(['\'', '"']);
        if format.is_empty()
            || format.contains(['\n', '\r'])
            || write!(
                String::new(),
                "{}",
                chrono::NaiveDate::default().format(format)
            )
            .is_err()
        {
            return Err(ImporterError::Config(
                "invalid output.date_format for date without time, expected e.g. %Y-%m-%d".into(),
            ));
        }
        if let Some(ref date) = self.open_date {
            chrono::NaiveDate::parse_from_str(date.trim(), "%Y-%m-%d").map_err(|_| {
                ImporterError::Config("invalid output.open_date, expected YYYY-MM-DD".into())
            })?;
        }
        if let Some(ref method) = self.booking_method
            && !["FIFO", "STRICT", "LIFO", "AVERAGE", "NONE"]
                .iter()
                .any(|m| method.eq_ignore_ascii_case(m))
        {
            return Err(ImporterError::Config(format!(
                "invalid output.booking_method '{method}', expected FIFO, STRICT, LIFO, AVERAGE or NONE"
            )));
        }
        Ok(())
    }
}
