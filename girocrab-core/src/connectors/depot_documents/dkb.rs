//! Statements of the DKB: purchases, fund distributions and dividends.
//!
//! Sales, redemptions, reversals, corporate actions, transfers and a Vorabpauschale are not read.
//! Nor are bonds and their interest, which state a nominal value instead of units, and the
//! half-yearly statement of a savings plan, which lists several purchases.

use std::sync::LazyLock;

use regex::{Captures, Regex};

use super::{Statement, StatementRule, Told};
use crate::models::SecurityDirection;
use crate::money::parse_cents;

pub(super) const RULE: StatementRule = StatementRule { bank: "dkb", parse };

macro_rules! regex {
    ($pattern:expr) => {{
        static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).unwrap());
        &*RE
    }};
}

fn parse(text: &str) -> Told {
    Told {
        statements: statement(text).into_iter().collect(),
        // how the bank words a reversal and which number it names is not known
        cancelled: Vec::new(),
    }
}

fn statement(text: &str) -> Option<Statement> {
    // the wording decides, not where a line ends
    let text = &text.split_whitespace().collect::<Vec<_>>().join(" ");
    // The wording of a reversal or a correction is not known: leave anything like it alone. That
    // includes income the bank announces to correct later: the new statement would come on top.
    let lower = text.to_lowercase();
    if [
        "storn",
        "korrektur",
        "korrigier",
        "berichtig",
        "neuabrechnung",
        "neu abgerechnet",
        "ersetzt",
    ]
    .iter()
    .any(|w| lower.contains(w))
    {
        return None;
    }
    // the title stands right before the table; a single order names its time in between
    let title = regex!(
        r"(Wertpapier Abrechnung (?:Kauf(?: Direkthandel)?|Ausgabe Investmentfonds)|Ausschüttung Investmentfonds|Gutschrift von Investmenterträgen|Dividendengutschrift|Ertragsgutschrift nach § 27 KStG)(?: Mischkursabrechnung)?(?: Auftrag vom [\d.]+ [\d:]+ Uhr)? Nominale "
    );
    // Several statements in one file: the parts could get mixed up. One under an unknown title still
    // has a table, a security or a total.
    let title = once(title, text)?;
    once(regex!(r"\bNominale\b"), text)?;
    once(regex!(r"\b[A-Z]{2}[A-Z0-9]{9}\d\b"), text)?;
    once(regex!(r"\bAusmachender Betrag\b"), text)?;
    match &title[1] {
        title if title.starts_with("Wertpapier Abrechnung") => purchase(text),
        title => income(text, title),
    }
}

fn purchase(text: &str) -> Option<Statement> {
    let traded = once(regex!(r"Ausführungskurs ([\d.]+,\d+) ([A-Z]{3})\b"), text)?;
    let mut price = decimal(&traded[1])?;
    let mut fx_rate = None;
    // all amounts are in EUR, only the price is not
    if &traded[2] != "EUR" {
        let rate = once(regex!(r"Devisenkurs \(EUR/([A-Z]{3})\) ([\d.]+,\d+)"), text)?;
        let units = decimal(&rate[2]).filter(|r| rate[1] == traded[2] && *r > 0.0)?;
        price /= units;
        fx_rate = Some(units);
    }
    // nothing but known costs between the value and the total: unknown ones could cancel out
    let sums = regex!(
        r"\bKurswert ([\d.]+,\d{2}) ?- EUR ((?:(?:Provision|Transaktionsentgelt Börse|Übertragungs-/Liefergebühr|Fremde Auslagen|Eigene Spesen|Fremde Abwicklungsgebühr für die Umschreibung von Namensaktien|Finanztransaktionssteuer) [\d.]+,\d{2} ?- EUR )*)Ausmachender Betrag ([\d.]+,\d{2}) ?- EUR"
    );
    let sums = once(sums, text)?;
    let (value, total) = (parse_cents(&sums[1]).ok()?, parse_cents(&sums[3]).ok()?);
    let (mut fees, mut taxes) = (0, 0);
    for cost in regex!(r"(\D+) ([\d.]+,\d{2}) ?- EUR ").captures_iter(&sums[2]) {
        let kind = if &cost[1] == "Finanztransaktionssteuer" {
            &mut taxes
        } else {
            &mut fees
        };
        *kind += parse_cents(&cost[2]).ok()?;
    }
    let mut s = common(text)?;
    if value + fees + taxes != total {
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
    // whole cents would be off by more than one percent, as for 0.0055 EUR
    if (price * 100.0 - s.price_cents as f64).abs() > price {
        return None;
    }
    s.value_cents = value;
    s.fees_cents = fees;
    s.taxes_cents = taxes;
    s.fx_rate = fx_rate;
    // "Ihr ETF-Sparplan Nr. 1", in capitals on older statements
    let plan = text.to_lowercase().contains("sparplan");
    s.booking_text = if plan { "Kauf (Sparplan)" } else { "Kauf" }.into();
    Some(s)
}

fn income(text: &str, title: &str) -> Option<Statement> {
    // `12,00 USD 10,00+ EUR` or `10,00+ EUR`; "Ausschüttung pro St." has no amount after it
    let gross = regex!(
        r"(?:Ausschüttung|Dividendengutschrift(?: nach § 27 KStG)?) (?:([\d.]+,\d{2}) ([A-Z]{3}) )?([\d.]+,\d{2}) ?\+ EUR"
    );
    let gross = once(gross, text)?;
    let value = parse_cents(&gross[3]).ok()?;
    let mut fx_rate = None;
    if let (Some(amount), Some(currency)) = (gross.get(1), gross.get(2)) {
        let rate = once(
            regex!(r"Devisenkurs EUR ?/ ?([A-Z]{3}) ([\d.]+,\d{4,})\b"),
            text,
        )?;
        let units = decimal(&rate[2]).filter(|r| rate[1] == *currency.as_str() && *r > 0.0)?;
        // the rate is rounded to four decimals or more
        let eur = decimal(amount.as_str())? / units;
        if (eur - value as f64 / 100.0).abs() > 0.006 + eur / units * 0.000_05 {
            return None;
        }
        fx_rate = Some(units);
    }
    let (mut taxes, mut parts) = (0, 2);
    // "Anrechenbare" and "Verrechnete anrechenbare" amounts are part of the calculation only
    for tax in regex!(
        r"(?:Einbehaltene Quellensteuer|Kapitalertragsteuer|Solidaritätszuschlag|Kirchensteuer) [\d,]+ ?% auf [\d.]+,\d{2} [A-Z]{3} ([\d.]+,\d{2}) ?- EUR"
    )
    .captures_iter(text)
    {
        taxes += parse_cents(&tax[1]).ok()?;
        parts += 1;
    }
    let net = cents(regex!(r"Ausmachender Betrag ([\d.]+,\d{2}) ?\+ EUR"), text)?;
    let mut s = common(text)?;
    // Every amount with a sign has to be known, or two others could cancel out: gross, net, each tax
    // and what the bank only sets off to calculate the tax.
    parts += regex!(
        r"\bVerrechnete(?:r Sparer-Pauschbetrag| anrechenbare ausländische Quellensteuer \(Verhältnis [\d.,]+ ?/ ?[\d.,]+\) auf [\d.]+,\d{2} EUR) [\d.]+,\d{2} ?- EUR"
    )
    .find_iter(text)
    .count();
    let signed = regex!(r",\d+ ?[-+] ?[A-Z]{3}\b").find_iter(text).count();
    if value - taxes != net || signed != parts {
        return None;
    }
    s.number = only(regex!(r"Abrechnungsnr\. (\d+)"), text)?;
    s.direction = SecurityDirection::Dividend.as_str().into();
    s.booking_date = date(regex!(r"Zahlbarkeitstag (\d{2}\.\d{2}\.\d{4})"), text)?;
    s.settlement_date = date(regex!(r"mit Wertstellung (\d{2}\.\d{2}\.\d{4})"), text)?;
    s.value_cents = value;
    s.taxes_cents = taxes;
    s.fx_rate = fx_rate;
    s.booking_text = title.into();
    Some(s)
}

/// Depot, units and security: the same on every statement.
fn common(text: &str) -> Option<Statement> {
    let table = regex!(
        r"Nominale .{0,80}?Stück ([\d.]+(?:,\d+)?) (.{1,200}?) ([A-Z]{2}[A-Z0-9]{9}\d) \(([A-Z0-9]{6})\)"
    );
    let c = once(table, text)?;
    let quantity = decimal(&c[1]).filter(|q| *q > 0.0)?;
    Some(Statement {
        number: String::new(),
        part: 0,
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

/// The only match of `re`: what is there twice may belong to another statement.
fn once<'t>(re: &Regex, text: &'t str) -> Option<Captures<'t>> {
    let mut all = re.captures_iter(text);
    let first = all.next()?;
    all.next().is_none().then_some(first)
}

/// The one value `re` finds; every page repeats it.
fn only(re: &Regex, text: &str) -> Option<String> {
    let mut all = re.captures_iter(text).map(|c| c[1].to_string());
    let first = all.next()?;
    all.all(|other| other == first).then_some(first)
}

fn cents(re: &Regex, text: &str) -> Option<i64> {
    parse_cents(&once(re, text)?[1]).ok()
}

fn decimal(german: &str) -> Option<f64> {
    german.replace('.', "").replace(',', ".").parse().ok()
}

/// ISO day.
fn date(re: &Regex, text: &str) -> Option<String> {
    let c = once(re, text)?;
    let iso = format!("{}-{}-{}", &c[1][6..], &c[1][3..5], &c[1][..2]);
    crate::dates::parse_iso(&iso).map(crate::dates::iso)
}
