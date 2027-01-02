//! Minimal seed grammar. Never interpret a malformed cost as a FIFO wildcard.
use crate::model::account::cost::Cost;
use crate::utils::currency_kind::is_fiat_currency;
use chrono::NaiveDate;
use rust_decimal::Decimal;

pub(super) struct ParsedSeedPosting {
    pub(super) account: String,
    pub(super) quantity: Decimal,
    pub(super) commodity: String,
    pub(super) cost: Option<Cost>,
}

pub(super) fn parse_seed_transaction_date(line: &str) -> Option<NaiveDate> {
    let mut fields = line.split_whitespace();
    let date = fields.next()?;
    match fields.next()? {
        "*" | "!" | "txn" => date.parse().ok(),
        _ => None,
    }
}

fn symbol(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"_.-".contains(&ch))
}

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
    // The writer pads even a 29-digit integer to decimal_places. Only
    // discard fractional zero padding, never significant digits.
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
    // A ticker can also be an ISO currency code. A cost annotation
    // (including {}) distinguishes a position from plain cash on replay.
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
