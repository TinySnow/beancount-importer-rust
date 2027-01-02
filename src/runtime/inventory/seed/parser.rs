//! 从历史账本中提取会影响持仓的最少信息。这里只识别常用交易头和成本标记。
//!
//! 忽略元数据、普通现金和无金额的自动平衡行。遇到写了一半的成本必须报错，
//! 否则原本指定批次的卖出会被误当成可任意取用队首的卖出。
use crate::model::account::cost::Cost;
use crate::utils::currency_kind::is_fiat_currency;
use chrono::NaiveDate;
use rust_decimal::Decimal;

/// 有符号数量决定买卖方向。商品标识持仓，成本中的币种标识买它用的钱。
pub(super) struct ParsedSeedPosting {
    pub(super) account: String,
    pub(super) quantity: Decimal,
    pub(super) commodity: String,
    pub(super) cost: Option<Cost>,
}

/// 只承认第二个字段是交易标记的日期行，防止把开户或商品声明当作成交。
pub(super) fn parse_seed_transaction_date(line: &str) -> Option<NaiveDate> {
    let mut fields = line.split_whitespace();
    let date = fields.next()?;
    match fields.next()? {
        "*" | "!" | "txn" => date.parse().ok(),
        _ => None,
    }
}

/// 检查持仓或计价单位是否为支持的单个符号，排除空串和夹杂的语法字符。
fn symbol(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"_.-".contains(&ch))
}

/// 解析一条缩进的过账。返回空表示无需入库，返回错误表示继续回放会改变持仓含义。
///
/// 允许过账标记、可选成本和后面的价格或注释。售价不影响剩余买入批次，因此不解析价格内容。
pub(super) fn parse_seed_posting_line(
    line: &str,
) -> Result<Option<ParsedSeedPosting>, &'static str> {
    let line = line.trim_start();
    let line = line.strip_prefix(['*', '!']).unwrap_or(line).trim_start();
    let Some((account, rest)) = line.split_once(char::is_whitespace) else {
        return Ok(None);
    };
    if !account.contains(':') || account.ends_with(':') || account.starts_with(';') {
        return Ok(None);
    }
    let rest = rest.trim_start();
    if rest.is_empty() || rest.starts_with(';') {
        return Ok(None);
    }
    let (units, rest) = rest
        .split_once(char::is_whitespace)
        .ok_or("missing seed commodity")?;
    // 写出器可能给接近上限的整数补小数零，导致原文超出可解析位数。
    // 第一次精确解析失败时只尝试删除小数末尾的零，不能截掉整数中的零或有效小数。
    let quantity = Decimal::from_str_exact(units)
        .or_else(|err| {
            if units.contains('.') && units.ends_with('0') {
                Decimal::from_str_exact(units.trim_end_matches('0'))
            } else {
                Err(err)
            }
        })
        .map_err(|_| "invalid seed quantity")?;
    let rest = rest.trim_start();
    let end = rest
        .find(|c: char| c.is_whitespace() || matches!(c, '{' | '@' | ';'))
        .unwrap_or(rest.len());
    let (commodity, tail) = rest.split_at(end);
    if !symbol(commodity) {
        return Err("invalid seed commodity");
    }
    let mut tail = tail.trim_start();
    let mut cost = None;
    let annotated = tail.starts_with('{');
    if let Some(raw) = tail.strip_prefix('{') {
        let (basis, rest) = raw.split_once('}').ok_or("unclosed cost")?;
        tail = rest.trim_start();
        if !basis.trim().is_empty() {
            cost = Some(parse_seed_cost(basis).ok_or("invalid cost")?);
        }
    }
    if !tail.is_empty() && !tail.starts_with(['@', ';']) {
        return Err("unsupported position suffix");
    }
    // 证券代码可能恰好也是法币代码。例如带 {} 的 CAD 卖出需要扣持仓，
    // 普通 CAD 现金行则跳过。空成本与没写成本在这里必须分开判断。
    if is_fiat_currency(commodity) && !annotated {
        return Ok(None);
    }
    Ok(Some(ParsedSeedPosting {
        account: account.into(),
        quantity,
        commodity: commodity.into(),
        cost,
    }))
}

/// 解析花括号内的非负单位成本和币种，后面可附日期、双引号标签或两者。
/// 首个逗号后直接遇到引号时省略了日期。无法识别的非空成本由上层作为坏行处理。
fn parse_seed_cost(raw: &str) -> Option<Cost> {
    let (price, rest) = raw
        .split_once(',')
        .map_or((raw, None), |(p, r)| (p, Some(r.trim())));
    let mut fields = price.split_whitespace();
    let number = Decimal::from_str_exact(fields.next()?).ok()?;
    let currency = fields.next()?;
    if number < Decimal::ZERO || !symbol(currency) || fields.next().is_some() {
        return None;
    }
    let mut cost = Cost::new(number, currency);
    let mut label = rest;
    if let Some(raw) = rest
        && !raw.starts_with('"')
    {
        let (date, remaining) = raw
            .split_once(',')
            .map_or((raw, None), |(d, r)| (d, Some(r.trim())));
        cost.date = Some(date.trim().parse().ok()?);
        label = remaining;
    }
    if let Some(value) = label {
        let text = value.strip_prefix('"')?.strip_suffix('"')?;
        if text.contains('"') {
            return None;
        }
        cost.label = Some(text.to_owned());
    }
    Some(cost)
}
