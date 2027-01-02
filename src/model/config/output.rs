//! YAML overrides retain missing values until provider and global settings are combined.
use crate::error::{ImporterError, ImporterResult};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputOverrides {
    pub date_format: Option<String>,
    pub decimal_places: Option<u32>,
    pub account_prefix: Option<String>,
    pub emit_open_directives: Option<bool>,
    pub open_date: Option<String>,
    pub booking_method: Option<String>,
}

impl OutputOverrides {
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OutputConfig {
    /// 交易写出时使用的日期格式。
    pub date_format: String,

    /// 金额格式化时使用的小数位数。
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

    pub fn validate(&self) -> ImporterResult<()> {
        if self.decimal_places > 28 {
            return Err(ImporterError::Config(
                "output.decimal_places must be 0..=28".into(),
            ));
        }
        use std::fmt::Write;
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
