//! Statements of the DKB: savings plan purchases, fund distributions and dividends.
//!
//! Sales, reversals, corporate actions, transfers and a Vorabpauschale are not read: there is no
//! example of a sale at the exchange or of a charged Vorabpauschale, and the others state no amount.

use std::sync::LazyLock;

use regex::Regex;

use super::{Statement, StatementRule};
use crate::models::SecurityDirection;
use crate::money::parse_cents;

pub(super) const RULE: StatementRule = StatementRule { bank: "dkb", parse };

macro_rules! regex {
    ($pattern:expr) => {{
        static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).unwrap());
        &*RE
    }};
}

fn parse(text: &str) -> Option<Statement> {
    // the wording of a reversal or a correction is not known: leave anything like it alone
    let lower = text.to_lowercase();
    if ["storno", "storniert", "korrektur", "berichtigung"]
        .iter()
        .any(|w| lower.contains(w))
    {
        return None;
    }
    // the title stands right before the table
    let title = regex!(
        r"(Wertpapier Abrechnung Kauf|Ausschüttung Investmentfonds|Dividendengutschrift) Nominale "
    );
    match &title.captures(text)?[1] {
        "Wertpapier Abrechnung Kauf" => purchase(text),
        title => income(text, title),
    }
}

fn purchase(text: &str) -> Option<Statement> {
    let price = regex!(r"Ausführungskurs ([\d.]+,\d+) EUR").captures(text)?;
    let price = decimal(&price[1])?;
    let value = cents(regex!(r"\bKurswert ([\d.]+,\d{2}) ?- EUR"), text)?;
    let fees = cents(regex!(r"\bProvision ([\d.]+,\d{2}) ?- EUR"), text).unwrap_or(0);
    let total = cents(regex!(r"Ausmachender Betrag ([\d.]+,\d{2}) ?- EUR"), text)?;
    let mut s = common(text)?;
    // other fees, accrued interest: not known by name, so the sum does not match
    if value + fees != total {
        return None;
    }
    // units are rounded to four decimals
    if (s.quantity * price - value as f64 / 100.0).abs() > 0.011 + price * 0.000_05 {
        return None;
    }
    s.number = only(regex!(r"Auftragsnummer (\S+)"), text)?;
    s.direction = SecurityDirection::Buy.as_str().into();
    s.booking_date = date(regex!(r"Schlusstag(?:/-Zeit)? (\d{2}\.\d{2}\.\d{4})"), text)?;
    s.settlement_date = date(regex!(r"mit Valuta (\d{2}\.\d{2}\.\d{4})"), text)?;
    s.price_cents = (price * 100.0).round() as i64;
    s.value_cents = value;
    s.fees_cents = fees;
    let plan = text.contains("Sparplan");
    s.booking_text = if plan { "Kauf (Sparplan)" } else { "Kauf" }.into();
    Some(s)
}

fn income(text: &str, title: &str) -> Option<Statement> {
    // `12,00 USD 10,00+ EUR` or `10,00+ EUR`; "Ausschüttung pro St." has no amount after it
    let gross = regex!(
        r"(?:Ausschüttung|Dividendengutschrift) (?:([\d.]+,\d{2}) ([A-Z]{3}) )?([\d.]+,\d{2}) ?\+ EUR"
    )
    .captures(text)?;
    let value = parse_cents(&gross[3]).ok()?;
    let foreign = gross.get(2).is_some_and(|c| c.as_str() != "EUR");
    let mut taxes = 0;
    // "Anrechenbare" and "Verrechnete anrechenbare" amounts are part of the calculation only
    for tax in regex!(
        r"(?:Einbehaltene Quellensteuer|Kapitalertragsteuer|Solidaritätszuschlag|Kirchensteuer) [\d,]+ ?% auf [\d.]+,\d{2} [A-Z]{3} ([\d.]+,\d{2}) ?- EUR"
    )
    .captures_iter(text)
    {
        taxes += parse_cents(&tax[1]).ok()?;
    }
    let net = cents(regex!(r"Ausmachender Betrag ([\d.]+,\d{2}) ?\+ EUR"), text)?;
    let mut s = common(text)?;
    if value - taxes != net {
        return None;
    }
    s.number = only(regex!(r"Abrechnungsnr\. (\d+)"), text)?;
    s.direction = SecurityDirection::Dividend.as_str().into();
    s.booking_date = date(regex!(r"Zahlbarkeitstag (\d{2}\.\d{2}\.\d{4})"), text)?;
    s.settlement_date = date(regex!(r"mit Wertstellung (\d{2}\.\d{2}\.\d{4})"), text)?;
    s.value_cents = value;
    s.taxes_cents = taxes;
    if foreign {
        let rate = regex!(r"Devisenkurs EUR ?/ ?[A-Z]{3} ([\d.]+,\d+)").captures(text)?;
        s.fx_rate = decimal(&rate[1]);
    }
    s.booking_text = title.into();
    Some(s)
}

/// Depot, units and security: the same on every statement.
fn common(text: &str) -> Option<Statement> {
    let c = regex!(
        r"Nominale .{0,80}?Stück ([\d.]+(?:,\d+)?) (.{1,200}?) ([A-Z]{2}[A-Z0-9]{9}\d) \(([A-Z0-9]{6})\)"
    )
    .captures(text)?;
    let quantity = decimal(&c[1]).filter(|q| *q > 0.0)?;
    Some(Statement {
        number: String::new(),
        depot: only(regex!(r"Depotnummer (\d+)"), text)?,
        direction: String::new(),
        booking_date: String::new(),
        settlement_date: String::new(),
        isin: c[3].into(),
        wkn: c[4].into(),
        name: c[2].into(),
        quantity,
        price_cents: 0,
        value_cents: 0,
        fees_cents: 0,
        taxes_cents: 0,
        fx_rate: None,
        booking_text: String::new(),
    })
}

/// The one value `re` finds; every page repeats it.
fn only(re: &Regex, text: &str) -> Option<String> {
    let mut all = re.captures_iter(text).map(|c| c[1].to_string());
    let first = all.next()?;
    all.all(|other| other == first).then_some(first)
}

fn cents(re: &Regex, text: &str) -> Option<i64> {
    parse_cents(&re.captures(text)?[1]).ok()
}

fn decimal(german: &str) -> Option<f64> {
    german.replace('.', "").replace(',', ".").parse().ok()
}

/// ISO day.
fn date(re: &Regex, text: &str) -> Option<String> {
    let c = re.captures(text)?;
    let iso = format!("{}-{}-{}", &c[1][6..], &c[1][3..5], &c[1][..2]);
    crate::dates::parse_iso(&iso).map(crate::dates::iso)
}
