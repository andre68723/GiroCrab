//! The wording and the order of the parts are the bank's; every name, number and amount is made up.

use std::sync::Arc;

use super::*;
use crate::connectors::{FetchResult, RemoteAccount, RemoteTransaction, store_fetch};
use crate::models::AccountKind;
use crate::pdf_text::glyph_pdf;
use crate::vault::Vault;

const DEPOT: &str = "500111222";
const OTHER_DEPOT: &str = "500333444";
const ISIN: &str = "IE00B0000000";

fn purchase(depot: &str, number: &str) -> Vec<String> {
    [
        "Depotnummer",
        depot,
        "Auftragsnummer",
        number,
        "Datum",
        "06.10.2026",
        "Wertpapier Abrechnung Kauf",
        "Nominale",
        "Wertpapierbezeichnung",
        "ISIN",
        "(WKN)",
        "Stück 2,5",
        "MUSTERFONDS WORLD ETF",
        "REG. SHARES USD ACC. ON",
        ISIN,
        "(A0B1C2)",
        "Handels-/Ausführungsplatz",
        "Außerbörslich",
        "Schlusstag/-Zeit",
        "05.10.2026 09:04:00",
        "Ausführungskurs",
        "400,125 EUR",
        "Kurswert",
        "1.000,31-",
        "EUR",
        "Provision",
        "1,50-",
        "EUR",
        "Ausmachender Betrag",
        "1.001,81-",
        "EUR",
        "Den Gegenwert buchen wir mit Valuta 07.10.2026 zu Lasten des Kontos 1000200030",
        "Ihr ETF-Sparplan Nr.",
        "1",
    ]
    .map(String::from)
    .to_vec()
}

/// In a foreign currency, with withheld tax abroad and at home.
fn dividend(depot: &str) -> Vec<String> {
    [
        "Dividendengutschrift",
        "Nominale",
        "Wertpapierbezeichnung",
        "ISIN",
        "(WKN)",
        "Stück 40",
        "MUSTER AG",
        "NAM. SF 1,00",
        "CH0000000000",
        "(B1C2D3)",
        "Zahlbarkeitstag",
        "12.05.2026",
        "Ex-Tag",
        "10.05.2026",
        "Devisenkurs",
        "EUR / CHF",
        "1,2500",
        "Devisenkursdatum",
        "12.05.2026",
        "Dividende pro Stück",
        "3,125",
        "CHF",
        "Dividendengutschrift",
        "125,00",
        "CHF",
        "100,00+",
        "EUR",
        "Einbehaltene Quellensteuer 35 % auf 125,00 CHF",
        "35,00-",
        "EUR",
        "Anrechenbare Quellensteuer 15 % auf 100,00 EUR",
        "15,00",
        "EUR",
        "Verrechnete anrechenbare ausländische Quellensteuer",
        "(Verhältnis 100/25) auf 15,00 EUR",
        "60,00 -",
        "EUR",
        "Kapitalertragsteuer 25 % auf 40,00 EUR",
        "10,00-",
        "EUR",
        "Solidaritätszuschlag 5,5 % auf 10,00 EUR",
        "0,55-",
        "EUR",
        "Ausmachender Betrag",
        "54,45+",
        "EUR",
        "Den Betrag buchen wir mit Wertstellung 14.05.2026 zu Gunsten des Kontos",
        "Depotnummer",
        depot,
        "Abrechnungsnr.",
        "70000000001",
    ]
    .map(String::from)
    .to_vec()
}

fn distribution(depot: &str) -> Vec<String> {
    [
        "Ausschüttung Investmentfonds",
        "Nominale",
        "Wertpapierbezeichnung",
        "ISIN",
        "(WKN)",
        "Stück 100,5",
        "MUSTERFONDS EUROPA",
        ISIN,
        "(A0B1C2)",
        "Zahlbarkeitstag",
        "15.06.2026",
        "Ausschüttung pro St.",
        "0,200000000",
        "EUR",
        "Ausschüttung",
        "20,10+",
        "EUR",
        "Ausmachender Betrag",
        "20,10+",
        "EUR",
        "Den Betrag buchen wir mit Wertstellung 15.06.2026 zu Gunsten des Kontos",
        "Depotnummer",
        depot,
        "Abrechnungsnr.",
        "70000000002",
    ]
    .map(String::from)
    .to_vec()
}

fn replaced(mut lines: Vec<String>, from: &str, to: &str) -> Vec<String> {
    let line = lines.iter_mut().find(|l| l.as_str() == from);
    *line.expect("a line of the statement") = to.into();
    lines
}

fn read(lines: &[String]) -> Option<Statement> {
    let mut told = (dkb::RULE.parse)(&lines.join("\n"));
    assert!(told.statements.len() < 2 && told.cancelled.is_empty());
    told.statements.pop()
}

/// A bank that does not exist, whose documents list several activities and name cancelled ones.
pub(super) const LIST_BLZ: &str = "99999999";
pub(super) const LIST_RULE: StatementRule = StatementRule {
    bank: "liste",
    parse: list,
};

/// Lines of `Depot 1`, `Kauf <number> <units> <cents>`, `Ertrag <number> <units> <cents>` and
/// `Storno <number>`.
fn list(text: &str) -> Told {
    let mut told = Told::default();
    let mut depot = "";
    for line in text.lines() {
        match line.split_whitespace().collect::<Vec<_>>()[..] {
            ["Depot", number] => depot = number,
            [kind @ ("Kauf" | "Ertrag"), number, units, cents] => {
                let mut s = read(&purchase(depot, number)).unwrap();
                s.quantity = units.parse().unwrap();
                s.value_cents = cents.parse().unwrap();
                if kind == "Ertrag" {
                    s.direction = "dividend".into();
                }
                told.statements.push(s);
            }
            ["Storno", number] => told.cancelled.push(Cancelled {
                depot: depot.into(),
                number: number.into(),
            }),
            _ => {}
        }
    }
    told
}

fn lines(lines: &[&str]) -> Vec<String> {
    let depot = format!("Depot {DEPOT}");
    let all = [&[depot.as_str()], lines].concat();
    all.into_iter().map(String::from).collect()
}

#[test]
fn a_parser_gets_the_text_with_its_lines() {
    let rule = StatementRule {
        bank: "test",
        parse: |text| {
            let mut s = read(&purchase(DEPOT, "1/1.00")).unwrap();
            s.name = text.into();
            Told {
                statements: vec![s],
                ..Default::default()
            }
        },
    };
    let text = rule.read(&glyph_pdf(&["Stück 2,5", "MUSTERFONDS  WELT"]));
    let text = &text.statements[0].name;
    let lines: Vec<&str> = text.lines().filter(|l| !l.is_empty()).collect();
    assert_eq!(lines, ["Stück 2,5", "MUSTERFONDS  WELT"]);
}

struct Bank {
    _dir: crate::test_support::TempDir,
    v: Arc<Vault>,
    conn: i64,
}

fn account(external_ref: &str, kind: AccountKind) -> RemoteAccount {
    RemoteAccount {
        external_ref: external_ref.into(),
        name: external_ref.into(),
        owner: String::new(),
        iban: String::new(),
        account_number: external_ref.into(),
        currency: "EUR".into(),
        kind,
        balance_cents: 0,
        balance_date: String::new(),
    }
}

fn login(v: &Vault, blz: &str) -> i64 {
    let key = format!("fints:{blz}");
    let kind = ConnectorKind::FinTsGeneric;
    let db = v.db().unwrap();
    let name = format!("login-{}", db.last_insert_rowid());
    Vault::add_bank_connection_keyed(&db, kind, &key, Some(blz), String::new(), name)
        .unwrap()
        .0
}

fn bank(blz: &str) -> Bank {
    let dir = crate::test_support::TempDir::new("girocrab-depot-documents");
    let path = dir.join("v.db").to_string_lossy().to_string();
    let v = Vault::open(path, vec![8u8; 32]).unwrap();
    let conn = login(&v, blz);
    let b = Bank { _dir: dir, v, conn };
    b.fetch(&[]);
    b
}

fn dkb() -> Bank {
    bank("12030000")
}

impl Bank {
    fn fetch(&self, transactions: &[RemoteTransaction]) {
        let data = FetchResult {
            accounts: vec![
                account("giro", AccountKind::Checking),
                account(DEPOT, AccountKind::Brokerage),
                account(OTHER_DEPOT, AccountKind::Brokerage),
            ],
            transactions: transactions.to_vec(),
            ..Default::default()
        };
        store_fetch(&self.v, ConnectorKind::FinTsGeneric, self.conn, data).unwrap();
    }

    fn id(&self, name: &str) -> i64 {
        let accounts = self.v.list_accounts().unwrap();
        accounts.iter().find(|a| a.name == name).unwrap().id
    }

    /// Files a statement at `at` and lets a fetch read it.
    fn file(&self, at: Option<&str>, lines: &[String]) -> i64 {
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        let pdf = glyph_pdf(&lines);
        let account = at.map(|a| self.id(a));
        let id = {
            let db = self.v.db().unwrap();
            let mime = "application/pdf";
            crate::documents::insert_doc(
                &db,
                None,
                account,
                "Abrechnung",
                "abrechnung",
                mime,
                "a.pdf",
                &pdf,
                "",
                "",
            )
            .unwrap()
            .unwrap()
        };
        self.fetch(&[]);
        id
    }

    /// Takes over what `from` has, as a sync between two devices does.
    fn merge(&self, from: &Bank) {
        let path = from._dir.join("copy.db").to_string_lossy().to_string();
        let _ = std::fs::remove_file(&path);
        from.v.write_snapshot(path.clone()).unwrap();
        self.v.merge_other_vault(path, vec![8u8; 32]).unwrap();
    }

    fn drafts(&self, depot: &str) -> Vec<SecurityDraft> {
        self.v.list_security_drafts(self.id(depot)).unwrap()
    }

    fn activities(&self, depot: &str) -> Vec<SecurityTransaction> {
        self.v.list_security_transactions(self.id(depot)).unwrap()
    }

    /// The document of each activity of `depot`, in the order of `activities`.
    fn sources(&self, depot: &str) -> Vec<Option<i64>> {
        let found = self.v.security_activity_documents(self.id(depot)).unwrap();
        let list = self.activities(depot);
        list.iter().map(|t| found.get(&t.id).copied()).collect()
    }

    fn approve(&self, depot: &str, documents: &[i64]) -> usize {
        self.approved(depot, documents).len()
    }

    fn approved(&self, depot: &str, documents: &[i64]) -> Vec<String> {
        let ids = self.drafts_of(depot, documents);
        self.v.approve_security_drafts(self.id(depot), ids).unwrap()
    }

    /// The `external_id`s of the drafts these documents give.
    fn drafts_of(&self, depot: &str, documents: &[i64]) -> Vec<String> {
        let mut all = self.drafts(depot);
        all.retain(|d| documents.contains(&d.document_id));
        all.into_iter().map(|d| d.transaction.external_id).collect()
    }

    /// Takes back the activities with these statement numbers.
    fn undo(&self, depot: &str, numbers: &[&str]) -> u32 {
        let ids = numbers.iter().map(|n| format!("beleg:dkb:{n}")).collect();
        self.v
            .undo_security_draft_approval(self.id(depot), ids)
            .unwrap()
    }

    fn import(&self, depot: &str, lines: &[String]) -> StatementImport {
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        self.v
            .import_depot_statement(self.id(depot), "Abrechnung_1.pdf".into(), glyph_pdf(&lines))
            .unwrap()
    }

    fn reject(&self, depot: &str, documents: &[i64]) -> u32 {
        let ids = self.drafts_of(depot, documents);
        self.v.reject_security_drafts(self.id(depot), ids).unwrap()
    }
}

#[test]
fn a_savings_plan_purchase_is_read() {
    let s = read(&purchase(DEPOT, "123456/78.00")).unwrap();
    assert_eq!(
        (s.depot.as_str(), s.number.as_str()),
        (DEPOT, "123456/78.00")
    );
    assert_eq!((s.isin.as_str(), s.wkn.as_str()), (ISIN, "A0B1C2"));
    assert_eq!(s.name, "MUSTERFONDS WORLD ETF REG. SHARES USD ACC. ON");
    assert_eq!((s.quantity, s.price_cents), (2.5, 400_13));
    assert_eq!(
        (s.value_cents, s.fees_cents, s.taxes_cents),
        (1_000_31, 1_50, 0)
    );
    assert_eq!(
        (s.booking_date.as_str(), s.settlement_date.as_str()),
        ("2026-10-05", "2026-10-07")
    );
    assert_eq!(
        (s.direction.as_str(), s.booking_text.as_str()),
        ("buy", "Kauf (Sparplan)")
    );
}

/// The purchase under another title, with `between` it and the table.
fn titled(title: &str, between: &[&str]) -> Vec<String> {
    let title = format!("Wertpapier Abrechnung {title}");
    let lines = purchase(DEPOT, "123456/78.00");
    let mut lines = replaced(lines, "Wertpapier Abrechnung Kauf", &title);
    let at = lines.iter().position(|l| *l == title).unwrap() + 1;
    lines.splice(at..at, between.iter().map(|l| l.to_string()));
    lines
}

#[test]
fn every_kind_of_purchase_is_read() {
    const ORDER: &str = "Auftrag vom 02.10.2026 08:15:30 Uhr";
    let expected = read(&purchase(DEPOT, "123456/78.00"));
    assert!(expected.is_some());
    for (title, between) in [
        ("Kauf", &[ORDER][..]),
        ("Kauf", &["Mischkursabrechnung", ORDER]),
        ("Ausgabe Investmentfonds", &[ORDER]),
        ("Kauf Direkthandel", &[]),
    ] {
        assert_eq!(read(&titled(title, between)), expected, "{title}");
    }
    // anything else there is not known
    for (title, between) in [
        ("Kauf", &["Teilausführung"][..]),
        ("Kauf aus Kapitalmaßnahme", &[]),
        ("Verkauf", &[ORDER]),
        ("Verkauf Direkthandel", &[]),
        ("Rücknahme Investmentfonds", &[ORDER]),
    ] {
        assert_eq!(read(&titled(title, between)), None, "{title}");
    }
}

/// The purchase with more costs after the Provision, and their sum in the total.
fn with_costs(costs: &[(&str, &str)], total: &str) -> Vec<String> {
    let mut lines = replaced(purchase(DEPOT, "1/1.00"), "1.001,81-", total);
    let at = lines
        .iter()
        .position(|l| l == "Ausmachender Betrag")
        .unwrap();
    let more = costs
        .iter()
        .flat_map(|(name, amount)| [*name, *amount, "EUR"]);
    lines.splice(at..at, more.map(String::from));
    lines
}

#[test]
fn every_known_cost_of_a_purchase_counts() {
    let exchange = [
        ("Transaktionsentgelt Börse", "0,83-"),
        ("Übertragungs-/Liefergebühr", "0,15-"),
    ];
    let abroad = [("Fremde Auslagen", "7,40-"), ("Eigene Spesen", "12,00-")];
    let shares = [(
        "Fremde Abwicklungsgebühr für die Umschreibung von Namensaktien",
        "0,70-",
    )];
    for (costs, total, fees) in [
        (&exchange[..], "1.002,79-", 2_48),
        (&abroad, "1.021,21-", 20_90),
        (&shares, "1.002,51-", 2_20),
    ] {
        let s = read(&with_costs(costs, total)).unwrap();
        assert_eq!(
            (s.value_cents, s.fees_cents, s.taxes_cents),
            (1_000_31, fees, 0)
        );
    }
    // a tax is no fee
    let s = read(&with_costs(
        &[("Finanztransaktionssteuer", "3,00-")],
        "1.004,81-",
    ));
    let s = s.unwrap();
    assert_eq!((s.fees_cents, s.taxes_cents), (1_50, 3_00));
}

#[test]
fn a_purchase_with_a_cost_nobody_knows_is_not_read() {
    for (name, total) in [
        ("Sonstiges Entgelt", "1.002,64-"),
        ("Stückzinsen für 12 Tage per 07.10.2026", "1.002,64-"),
        // known, but the total leaves it out
        ("Fremde Auslagen", "1.001,81-"),
    ] {
        assert_eq!(read(&with_costs(&[(name, "0,83-")], total)), None, "{name}");
    }
    // two that cancel out: the total is right, but what they are is not known
    let costs = [("Sonstiges Entgelt", "5,00-"), ("Erstattung", "5,00+")];
    assert_eq!(read(&with_costs(&costs, "1.001,81-")), None);
}

#[test]
fn the_tax_on_a_purchase_is_part_of_its_cash_booking() {
    let b = dkb();
    b.fetch(&[RemoteTransaction {
        account_ref: "giro".into(),
        external_id: "b1".into(),
        booking_date: "2026-10-07".into(),
        value_date: "2026-10-07".into(),
        amount_cents: -1_004_81,
        currency: "EUR".into(),
        purpose: "Wertpapierkauf".into(),
        ..Default::default()
    }]);
    let lines = with_costs(&[("Finanztransaktionssteuer", "3,00-")], "1.004,81-");
    let doc = b.file(Some(DEPOT), &lines);
    assert_eq!(b.approve(DEPOT, &[doc]), 1);
    assert!(b.activities(DEPOT)[0].cash_transaction_id.is_some());
}

/// 2.5 units at 500.15 USD, 1.25 USD for one EUR.
fn purchase_abroad(rate: &str) -> Vec<String> {
    let lines = replaced(purchase(DEPOT, "1/1.00"), "400,125 EUR", "500,15 USD");
    let mut lines = replaced(lines, "1.000,31-", "1.000,30-");
    lines = replaced(lines, "1.001,81-", "1.001,80-");
    let at = lines.iter().position(|l| l == "Kurswert").unwrap();
    lines.insert(at, rate.into());
    lines
}

#[test]
fn a_purchase_at_a_price_in_a_foreign_currency_is_read_in_eur() {
    let s = read(&purchase_abroad(
        "Devisenkurs (EUR/USD) 1,2500 vom 05.10.2026",
    ))
    .unwrap();
    assert_eq!((s.price_cents, s.fx_rate), (400_12, Some(1.25)));
    assert_eq!((s.value_cents, s.fees_cents), (1_000_30, 1_50));

    for rate in [
        "Devisenkurs (EUR/CHF) 1,2500 vom 05.10.2026",
        "Devisenkurs (EUR/USD) 1,2600 vom 05.10.2026",
        "Devisenkurs (EUR/USD) 0,0000 vom 05.10.2026",
        "Devisenkurs (USD/EUR) 0,8000 vom 05.10.2026",
    ] {
        assert_eq!(read(&purchase_abroad(rate)), None, "{rate}");
    }
}

#[test]
fn a_purchase_at_a_price_whole_cents_cannot_hold_is_not_read() {
    let price = |units: &str, price: &str, value: &str, total: &str| {
        let lines = replaced(purchase(DEPOT, "1/1.00"), "400,125 EUR", price);
        let lines = replaced(replaced(lines, "Stück 2,5", units), "1.000,31-", value);
        read(&replaced(lines, "1.001,81-", total)).map(|s| s.price_cents)
    };
    assert_eq!(
        price("Stück 10.000", "0,0055 EUR", "55,00-", "56,50-"),
        None
    );
    assert_eq!(price("Stück 250", "0,004 EUR", "1,00-", "2,50-"), None);
    assert_eq!(price("Stück 1.000", "0,015 EUR", "15,00-", "16,50-"), None);
    // exact, and off by less than one percent
    assert_eq!(
        price("Stück 1.000", "0,02 EUR", "20,00-", "21,50-"),
        Some(2)
    );
    assert_eq!(
        price("Stück 1.000", "0,752 EUR", "752,00-", "753,50-"),
        Some(75)
    );
}

#[test]
fn income_with_a_rate_that_does_not_fit_is_not_read() {
    assert!(read(&dividend(DEPOT)).is_some());
    for (from, to) in [
        ("EUR / CHF", "EUR / USD"),
        ("EUR / CHF", "CHF / EUR"),
        ("1,2500", "1,2600"),
        ("1,2500", "0,0000"),
        ("1,2500", "12.500,0000"),
        ("Devisenkurs", "Kurs"),
    ] {
        assert_eq!(read(&replaced(dividend(DEPOT), from, to)), None, "{to}");
    }
    // the rate itself is rounded
    let rounded = replaced(dividend(DEPOT), "1,2500", "1,25004");
    assert!(read(&rounded).is_some());
}

#[test]
fn only_a_purchase_of_a_savings_plan_says_so() {
    let text = |line: &str| {
        let lines = replaced(purchase(DEPOT, "1/1.00"), "Ihr ETF-Sparplan Nr.", line);
        read(&lines).unwrap().booking_text
    };
    assert_eq!(text("IHR ETF-SPARPLAN NR."), "Kauf (Sparplan)");
    assert_eq!(text("Seite"), "Kauf");
}

#[test]
fn a_file_with_several_statements_is_not_read() {
    let one = || purchase(DEPOT, "123456/78.00");
    for second in [
        one(),
        purchase(DEPOT, "123457/78.00"),
        distribution(DEPOT),
        titled("Ausgabe Investmentfonds", &[]),
    ] {
        assert_eq!(read(&[one(), second].concat()), None);
    }
}

#[test]
fn a_statement_next_to_one_with_an_unknown_title_is_not_read() {
    // the same amounts, but another security, units and day
    let mut unknown = distribution(DEPOT);
    for (from, to) in [
        ("Ausschüttung Investmentfonds", "Ertrag aus Umtausch"),
        ("Stück 100,5", "Stück 7"),
        (ISIN, "DE0000000000"),
        ("15.06.2026", "01.06.2026"),
    ] {
        unknown = replaced(unknown, from, to);
    }
    let known = || distribution(DEPOT);
    assert!(read(&known()).is_some());
    // whole, only its table, only its day
    for part in [&unknown[..], &unknown[1..9], &unknown[9..11]] {
        assert_eq!(read(&[part, &known()].concat()), None, "{part:?}");
        assert_eq!(read(&[&known(), part].concat()), None, "{part:?}");
    }
}

#[test]
fn gross_and_the_taxes_really_withheld_are_read_from_income() {
    let s = read(&dividend(DEPOT)).unwrap();
    assert_eq!(
        (s.value_cents, s.taxes_cents, s.fx_rate),
        (100_00, 45_55, Some(1.25))
    );
    assert_eq!((s.direction.as_str(), s.quantity), ("dividend", 40.0));
    assert_eq!(
        (s.booking_date.as_str(), s.settlement_date.as_str()),
        ("2026-05-12", "2026-05-14")
    );

    let s = read(&distribution(DEPOT)).unwrap();
    assert_eq!((s.value_cents, s.taxes_cents, s.fx_rate), (20_10, 0, None));
    assert_eq!(s.booking_text, "Ausschüttung Investmentfonds");
}

/// How funds paid out before 2018, here in a foreign currency.
fn old_distribution(depot: &str) -> Vec<String> {
    [
        "Gutschrift von Investmenterträgen",
        "Nominale",
        "Wertpapierbezeichnung",
        "ISIN",
        "(WKN)",
        "Stück 80",
        "MUSTERFONDS EUROPA",
        ISIN,
        "(A0B1C2)",
        "Zahlbarkeitstag",
        "14.03.2016",
        "Ertrag pro St.",
        "0,312500000",
        "USD",
        "Devisenkurs",
        "EUR / USD",
        "1,2500",
        "Ausschüttung",
        "25,00",
        "USD",
        "20,00+",
        "EUR",
        "Kapitalertragsteuer 25 % auf 20,00 EUR",
        "5,00-",
        "EUR",
        "Solidaritätszuschlag 5,5 % auf 5,00 EUR",
        "0,27-",
        "EUR",
        "Ausmachender Betrag",
        "14,73+",
        "EUR",
        "Den Betrag buchen wir mit Wertstellung 16.03.2016 zu Gunsten des Kontos",
        "Depotnummer",
        depot,
        "Abrechnungsnr.",
        "70000000003",
    ]
    .map(String::from)
    .to_vec()
}

/// Paid from the company's own capital: no tax is withheld.
fn tax_free_dividend(depot: &str) -> Vec<String> {
    [
        "Ertragsgutschrift nach § 27 KStG",
        "Nominale",
        "Wertpapierbezeichnung",
        "ISIN",
        "(WKN)",
        "Stück 60",
        "MUSTER AG",
        "NAMENS-AKTIEN O.N.",
        "DE0000000000",
        "(B1C2D3)",
        "Zahlbarkeitstag",
        "11.05.2020",
        "Ertrag pro Stück",
        "0,75",
        "EUR",
        "Dividendengutschrift nach § 27 KStG",
        "45,00+",
        "EUR",
        "Ausmachender Betrag",
        "45,00+",
        "EUR",
        "Den Betrag buchen wir mit Wertstellung 12.05.2020 zu Gunsten des Kontos",
        "Depotnummer",
        depot,
        "Abrechnungsnr.",
        "70000000004",
    ]
    .map(String::from)
    .to_vec()
}

#[test]
fn older_fund_income_and_tax_free_dividends_are_read() {
    let s = read(&old_distribution(DEPOT)).unwrap();
    assert_eq!(
        (s.value_cents, s.taxes_cents, s.fx_rate),
        (20_00, 5_27, Some(1.25))
    );
    assert_eq!((s.direction.as_str(), s.quantity), ("dividend", 80.0));
    assert_eq!(
        (s.booking_date.as_str(), s.settlement_date.as_str()),
        ("2016-03-14", "2016-03-16")
    );
    assert_eq!(s.booking_text, "Gutschrift von Investmenterträgen");

    let s = read(&tax_free_dividend(DEPOT)).unwrap();
    assert_eq!((s.value_cents, s.taxes_cents, s.fx_rate), (45_00, 0, None));
    assert_eq!(
        (s.direction.as_str(), s.number.as_str()),
        ("dividend", "70000000004")
    );
    assert_eq!(s.booking_text, "Ertragsgutschrift nach § 27 KStG");
}

#[test]
fn income_in_doubt_is_not_read() {
    // the bank will reverse it and pay again: a second statement would come on top
    let mut provisional = old_distribution(DEPOT);
    provisional
        .push("Später folgt eine Korrektur durch eine Storno- und eine Neuabrechnung".into());
    for lines in [
        provisional,
        replaced(old_distribution(DEPOT), "0,27-", "0,37-"),
        replaced(tax_free_dividend(DEPOT), "45,00+", "46,00+"),
        replaced(
            old_distribution(DEPOT),
            "Gutschrift von Investmenterträgen",
            "Zinsgutschrift",
        ),
        replaced(
            tax_free_dividend(DEPOT),
            "Ertragsgutschrift nach § 27 KStG",
            "Kapitalrückzahlung",
        ),
    ] {
        assert_eq!(read(&lines), None, "{lines:?}");
    }
}

#[test]
fn income_with_unknown_parts_that_cancel_out_is_not_read() {
    let with = |parts: &[&str]| {
        let mut lines = distribution(DEPOT);
        let total = lines.iter().position(|l| l == "Ausmachender Betrag");
        let at = total.unwrap();
        lines.splice(at..at, parts.iter().map(|p| p.to_string()));
        read(&lines)
    };
    for (less, more) in [
        ("1,00-", "1,00+"),
        ("1,00 -", "1,00 +"),
        ("1,00-", "1,00 +"),
    ] {
        let parts = ["Entgelt", less, "EUR", "Erstattung", more, "EUR"];
        assert_eq!(with(&parts), None, "{less} {more}");
    }
    // known, and no part of the sum
    assert!(with(&["Verrechneter Sparer-Pauschbetrag", "20,10 -", "EUR"]).is_some());
}

#[test]
fn a_space_before_the_sign_makes_no_difference() {
    let expected = read(&dividend(DEPOT));
    assert!(expected.is_some());
    for (from, to) in [
        ("100,00+", "100,00 +"),
        ("35,00-", "35,00 -"),
        ("60,00 -", "60,00-"),
        ("0,55-", "0,55 -"),
        ("54,45+", "54,45 +"),
    ] {
        assert_eq!(read(&replaced(dividend(DEPOT), from, to)), expected, "{to}");
    }
}

/// The dividend settled again: another number, more tax, a later value date.
fn settled_again() -> Vec<String> {
    let mut lines = dividend(DEPOT);
    for (from, to) in [
        ("70000000001", "70000000009"),
        ("0,55-", "0,65-"),
        ("54,45+", "54,35+"),
        (
            "Den Betrag buchen wir mit Wertstellung 14.05.2026 zu Gunsten des Kontos",
            "Den Betrag buchen wir mit Wertstellung 20.07.2026 zu Gunsten des Kontos",
        ),
    ] {
        lines = replaced(lines, from, to);
    }
    lines
}

#[test]
fn income_settled_again_does_not_come_on_top() {
    assert!(read(&settled_again()).is_some(), "nothing on it says so");
    // the first one is approved
    let b = dkb();
    let first = b.file(Some(DEPOT), &dividend(DEPOT));
    b.approve(DEPOT, &[first]);
    b.file(Some(DEPOT), &settled_again());
    assert!(b.drafts(DEPOT).is_empty());
    // its approval is taken back: two statements, nobody knows which one counts
    b.undo(DEPOT, &["70000000001"]);
    assert!(b.drafts(DEPOT).is_empty());
    b.v.delete_document(first).unwrap();
    assert_eq!(b.drafts(DEPOT).len(), 1);

    // the first one is rejected
    let b = dkb();
    let first = b.file(Some(DEPOT), &dividend(DEPOT));
    b.reject(DEPOT, &[first]);
    b.file(Some(DEPOT), &settled_again());
    assert_eq!(b.drafts(DEPOT).len(), 1);

    // the bank lists the first one itself
    let b = dkb();
    let doc = b.file(Some(DEPOT), &dividend(DEPOT));
    let mut listed = b.drafts(DEPOT)[0].transaction.clone();
    listed.external_id = "bank-1".into();
    let depot = b.id(DEPOT);
    upsert(&b.v.db().unwrap(), depot, &listed).unwrap();
    b.v.delete_document(doc).unwrap();
    b.file(Some(DEPOT), &settled_again());
    assert!(b.drafts(DEPOT).is_empty());
}

#[test]
fn income_of_another_day_or_security_stays_a_draft() {
    let b = dkb();
    b.file(Some(DEPOT), &dividend(DEPOT));
    let mut later = settled_again();
    later = replaced(later, "12.05.2026", "12.08.2026");
    b.file(Some(DEPOT), &later);
    let other = replaced(settled_again(), "CH0000000000", "CH1111111111");
    b.file(Some(DEPOT), &replaced(other, "70000000009", "70000000008"));
    assert_eq!(b.drafts(DEPOT).len(), 3);
}

#[test]
fn a_statement_that_mentions_a_correction_is_not_read() {
    for word in [
        "Stornierung",
        "Korrigierte Abrechnung",
        "Berichtigte Abrechnung",
        "Neuabrechnung",
        "Diese Abrechnung ersetzt die vorige",
    ] {
        let lines = [distribution(DEPOT), vec![word.into()]].concat();
        assert_eq!(read(&lines), None, "{word}");
    }
}

#[test]
fn a_statement_in_doubt_is_not_read() {
    let p = || purchase(DEPOT, "123456/78.00");
    for lines in [
        replaced(p(), "1.001,81-", "1.004,81-"),
        replaced(p(), "Stück 2,5", "Stück 2,6"),
        // a price in a currency without its rate
        replaced(p(), "400,125 EUR", "400,125 USD"),
        replaced(p(), "Provision", "Storno Provision"),
        replaced(
            p(),
            "Wertpapier Abrechnung Kauf",
            "Wertpapier Abrechnung Verkauf",
        ),
        replaced(dividend(DEPOT), "0,55-", "0,65-"),
        replaced(
            distribution(DEPOT),
            "Ausschüttung Investmentfonds",
            "Vorabpauschale Investmentfonds",
        ),
        // two depots on one statement
        [p(), vec!["Depotnummer".into(), OTHER_DEPOT.into()]].concat(),
    ] {
        assert_eq!(read(&lines), None, "{lines:?}");
    }
    // a part is missing
    for i in 0..p().len() {
        let mut lines = p();
        if [
            "Datum",
            "06.10.2026",
            "Handels-/Ausführungsplatz",
            "Außerbörslich",
        ]
        .contains(&lines[i].as_str())
            || lines[i].starts_with("Ihr ETF")
            || i == lines.len() - 1
        {
            continue;
        }
        lines.remove(i);
        if let Some(s) = read(&lines) {
            // the name and the column titles are not needed to be sure of the numbers
            assert_eq!(
                (s.value_cents, s.fees_cents, s.quantity),
                (1_000_31, 1_50, 2.5)
            );
        }
    }
}

#[test]
fn a_statement_waits_for_approval_and_then_is_an_activity_with_its_booking() {
    let b = dkb();
    b.fetch(&[RemoteTransaction {
        account_ref: "giro".into(),
        external_id: "b1".into(),
        booking_date: "2026-10-07".into(),
        value_date: "2026-10-07".into(),
        amount_cents: -1_001_81,
        currency: "EUR".into(),
        purpose: "Wertpapierkauf".into(),
        ..Default::default()
    }]);
    let doc = b.file(Some(DEPOT), &purchase(DEPOT, "1/1.00"));
    assert!(b.activities(DEPOT).is_empty(), "nothing without approval");
    let drafts = b.drafts(DEPOT);
    assert_eq!(drafts.len(), 1);
    assert_eq!(
        (drafts[0].document_id, drafts[0].transaction.value_cents),
        (doc, 1_000_31)
    );

    assert_eq!(b.approve(DEPOT, &[doc]), 1);
    assert_eq!(b.approve(DEPOT, &[doc]), 0, "only once");
    b.fetch(&[]);
    assert!(b.drafts(DEPOT).is_empty());
    let list = b.activities(DEPOT);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].direction, SecurityDirection::Buy);
    assert!(list[0].cash_transaction_id.is_some());
}

#[test]
fn the_number_on_the_statement_decides_the_depot() {
    let b = dkb();
    // both depots may use the same number for a statement
    b.file(None, &purchase(DEPOT, "1/1.00"));
    b.file(Some("giro"), &purchase(OTHER_DEPOT, "1/1.00"));
    assert_eq!((b.drafts(DEPOT).len(), b.drafts(OTHER_DEPOT).len()), (1, 1));
    // filed at one depot, naming another
    b.file(Some(DEPOT), &purchase(OTHER_DEPOT, "2/1.00"));
    // a depot GiroCrab does not know
    b.file(None, &purchase("500999999", "3/1.00"));
    assert_eq!((b.drafts(DEPOT).len(), b.drafts(OTHER_DEPOT).len()), (1, 1));
}

#[test]
fn a_depot_in_two_logins_gets_no_draft() {
    let b = dkb();
    b.file(None, &purchase(DEPOT, "1/1.00"));
    assert_eq!(b.drafts(DEPOT).len(), 1);
    let second = login(&b.v, "12030000");
    b.v.db()
        .unwrap()
        .execute(
            "INSERT INTO accounts(connection_id, group_id, external_ref, name, account_number, kind)
             SELECT ?1, group_id, 'twin', 'twin', '00' || account_number, kind
               FROM accounts WHERE name = ?2",
            params![second, DEPOT],
        )
        .unwrap();
    assert!(b.drafts(DEPOT).is_empty());
}

#[test]
fn the_same_statement_twice_is_one_draft_and_contradicting_ones_are_none() {
    let b = dkb();
    b.file(Some(DEPOT), &purchase(DEPOT, "1/1.00"));
    b.file(
        None,
        &[purchase(DEPOT, "1/1.00"), vec!["Kopie".into()]].concat(),
    );
    assert_eq!(b.drafts(DEPOT).len(), 1);
    b.file(
        None,
        &replaced(
            purchase(DEPOT, "1/1.00"),
            "05.10.2026 09:04:00",
            "06.10.2026 09:04:00",
        ),
    );
    assert!(b.drafts(DEPOT).is_empty());
}

#[test]
fn what_the_bank_lists_itself_is_no_draft() {
    let b = dkb();
    // two equal purchases on one day, the bank lists one of them
    b.file(Some(DEPOT), &purchase(DEPOT, "1/1.00"));
    b.file(Some(DEPOT), &purchase(DEPOT, "2/1.00"));
    let mut listed = b.drafts(DEPOT)[0].transaction.clone();
    listed.external_id = "bank-1".into();
    listed.booking_date = listed.settlement_date.clone();
    let depot = b.id(DEPOT);
    upsert(&b.v.db().unwrap(), depot, &listed).unwrap();
    let left = b.drafts(DEPOT);
    assert_eq!(left.len(), 1);
    b.approve(DEPOT, &[left[0].document_id]);
    assert_eq!(b.activities(DEPOT).len(), 2);
    assert!(b.drafts(DEPOT).is_empty(), "two purchases, two activities");
}

#[test]
fn another_source_may_round_units_or_state_the_net_amount() {
    let purchase = || purchase(DEPOT, "1/1.00");
    type Change = fn(&mut SecurityTransaction);
    let cases: [(Vec<String>, Change, usize); 6] = [
        (purchase(), |t| t.quantity = 0.0, 0),
        (purchase(), |t| t.quantity = 2.499, 0),
        // 1.000,31 and 1,50 in one amount
        (
            purchase(),
            |t| (t.value_cents, t.fees_cents) = (1_001_81, 0),
            0,
        ),
        (
            dividend(DEPOT),
            |t| (t.value_cents, t.taxes_cents) = (54_45, 0),
            0,
        ),
        (purchase(), |t| t.value_cents += 1, 1),
        (purchase(), |t| t.direction = SecurityDirection::Sell, 1),
    ];
    for (i, (lines, change, left)) in cases.into_iter().enumerate() {
        let b = dkb();
        b.file(Some(DEPOT), &lines);
        let mut listed = b.drafts(DEPOT)[0].transaction.clone();
        listed.external_id = "bank-1".into();
        change(&mut listed);
        let depot = b.id(DEPOT);
        upsert(&b.v.db().unwrap(), depot, &listed).unwrap();
        assert_eq!(b.drafts(DEPOT).len(), left, "case {i}");
    }
}

#[test]
fn a_statement_from_another_device_is_read_after_the_merge() {
    let (a, b) = (dkb(), dkb());
    a.file(Some(DEPOT), &purchase(DEPOT, "1/1.00"));
    let done = a.file(None, &dividend(DEPOT));
    a.approve(DEPOT, &[done]);
    b.merge(&a);
    assert_eq!(b.v.list_accounts().unwrap().len(), 3, "the same login");
    let drafts = b.drafts(DEPOT);
    assert_eq!(drafts.len(), 1, "the approved one is no draft here either");
    assert_eq!(drafts[0].transaction.direction, SecurityDirection::Buy);
    assert_eq!(b.activities(DEPOT).len(), 1);
}

#[test]
fn sorting_the_documents_of_another_bank_brings_nothing_back() {
    let b = dkb();
    let doc = b.file(None, &purchase(DEPOT, "1/1.00"));
    b.reject(DEPOT, &[doc]);
    let other = login(&b.v, "50010517");
    assert_eq!(b.v.resort_portal_documents(other).unwrap().drafts, 0);
    b.fetch(&[]);
    assert!(b.drafts(DEPOT).is_empty());
}

#[test]
fn a_rejected_draft_comes_back_only_when_documents_are_sorted_again() {
    let b = dkb();
    let doc = b.file(Some(DEPOT), &purchase(DEPOT, "1/1.00"));
    let kept = b.file(Some(DEPOT), &dividend(DEPOT));
    assert_eq!((b.reject(DEPOT, &[doc]), b.approve(DEPOT, &[kept])), (1, 1));
    b.fetch(&[]);
    assert!(b.drafts(DEPOT).is_empty());

    assert_eq!(b.v.resort_portal_documents(b.conn).unwrap().drafts, 1);
    assert_eq!(b.drafts(DEPOT)[0].document_id, doc);
    assert_eq!(b.activities(DEPOT).len(), 1, "the approved one stays");
    // rejected again: gone again, a copy of the document does not bring it back
    let copy = [purchase(DEPOT, "1/1.00"), vec!["Kopie".into()]].concat();
    b.file(Some(DEPOT), &copy);
    b.v.resort_portal_documents(b.conn).unwrap();
    b.reject(DEPOT, &[doc]);
    assert!(b.drafts(DEPOT).is_empty());
    b.v.resort_portal_documents(b.conn).unwrap();
    assert_eq!(b.approve(DEPOT, &[doc]), 1);
    assert_eq!(b.activities(DEPOT).len(), 2);
}

#[test]
fn a_deleted_document_takes_its_draft_but_not_the_activity() {
    let b = dkb();
    let open = b.file(Some(DEPOT), &purchase(DEPOT, "1/1.00"));
    let done = b.file(Some(DEPOT), &dividend(DEPOT));
    b.approve(DEPOT, &[done]);
    for doc in [open, done] {
        b.v.delete_document(doc).unwrap();
    }
    assert!(b.drafts(DEPOT).is_empty());
    assert_eq!(b.activities(DEPOT).len(), 1);
    let left: i64 =
        b.v.db()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM settings WHERE key LIKE 'doc.depot_activity.%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(left, 0);
}

#[test]
fn other_banks_with_the_same_print_service_are_not_read() {
    let b = bank("50010517");
    b.file(Some(DEPOT), &purchase(DEPOT, "1/1.00"));
    assert!(b.drafts(DEPOT).is_empty());
    assert_eq!(b.v.resort_portal_documents(b.conn).unwrap().drafts, 0);
}

#[test]
fn statements_an_older_version_stored_are_read_when_the_vault_opens() {
    let b = dkb();
    b.file(Some(DEPOT), &purchase(DEPOT, "1/1.00"));
    let db = b.v.db().unwrap();
    db.execute_batch(
        "DELETE FROM settings WHERE key LIKE 'doc.depot_activity.%';
         UPDATE settings SET value = '3' WHERE key = 'activities.version'",
    )
    .unwrap();
    crate::connectors::derive_stored_activities(&db).unwrap();
    drop(db);
    assert_eq!(b.drafts(DEPOT).len(), 1);
}

#[test]
fn a_statement_an_older_version_could_not_read_is_offered_when_the_vault_opens() {
    let b = dkb();
    let doc = b.file(Some(DEPOT), &titled("Ausgabe Investmentfonds", &[]));
    let db = b.v.db().unwrap();
    db.execute(
        "UPDATE settings SET value = json_set(value, '$.version', 1, '$.told.statements', json('[]'))
          WHERE key = ?1",
        [format!("{READ_KEY}{doc}")],
    )
    .unwrap();
    assert!(drafts(&db, depot_id(&db)).unwrap().is_empty());
    db.execute(
        "UPDATE settings SET value = '4' WHERE key = 'activities.version'",
        [],
    )
    .unwrap();
    crate::connectors::derive_stored_activities(&db).unwrap();
    assert_eq!(drafts(&db, depot_id(&db)).unwrap().len(), 1);
}

fn depot_id(db: &Connection) -> i64 {
    db.query_row("SELECT id FROM accounts WHERE name = ?1", [DEPOT], |r| {
        r.get(0)
    })
    .unwrap()
}

#[test]
fn an_approval_taken_back_frees_the_booking_and_opens_the_drafts() {
    let b = dkb();
    b.fetch(&[RemoteTransaction {
        account_ref: "giro".into(),
        external_id: "b1".into(),
        booking_date: "2026-10-07".into(),
        value_date: "2026-10-07".into(),
        amount_cents: -1_001_81,
        currency: "EUR".into(),
        purpose: "Wertpapierkauf".into(),
        ..Default::default()
    }]);
    let docs = [
        b.file(Some(DEPOT), &purchase(DEPOT, "1/1.00")),
        b.file(Some(DEPOT), &dividend(DEPOT)),
    ];
    let numbers = ["1/1.00", "70000000001"];
    assert_eq!(b.undo(DEPOT, &numbers), 0, "nothing approved yet");
    assert_eq!(b.approve(DEPOT, &docs), 2);
    assert_eq!(b.undo(OTHER_DEPOT, &numbers), 0);
    assert_eq!(b.undo(DEPOT, &numbers), 2);
    assert_eq!(b.undo(DEPOT, &numbers), 0, "only once");
    assert!(b.activities(DEPOT).is_empty());
    let linked: i64 =
        b.v.db()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM security_transactions WHERE cash_transaction_id IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(linked, 0, "the booking is free for another activity");
    b.fetch(&[]);
    assert_eq!(b.drafts(DEPOT).len(), 2, "also after a fetch");

    // approved once more: linked once more
    assert_eq!(b.approve(DEPOT, &docs), 2);
    let list = b.activities(DEPOT);
    let buy = list
        .iter()
        .find(|t| t.direction == SecurityDirection::Buy)
        .unwrap();
    assert!(buy.cash_transaction_id.is_some());
    // and a draft that was opened again can be rejected
    b.undo(DEPOT, &numbers[..1]);
    assert_eq!(b.reject(DEPOT, &docs[..1]), 1);
    assert!(b.drafts(DEPOT).is_empty());
    assert_eq!(b.activities(DEPOT).len(), 1);
}

#[test]
fn a_statement_added_to_a_depot_is_offered_at_once() {
    let b = dkb();
    let p = purchase(DEPOT, "1/1.00");
    assert_eq!(b.import(DEPOT, &p), StatementImport::Draft);
    assert_eq!(b.drafts(DEPOT).len(), 1);
    assert_eq!(b.drafts(DEPOT)[0].document_title, "Abrechnung 1");
    assert_eq!(b.import(DEPOT, &p), StatementImport::AlreadyStored);
    // it names the other depot of the login, or one GiroCrab does not know
    let other = purchase(OTHER_DEPOT, "2/1.00");
    assert_eq!(b.import(DEPOT, &other), StatementImport::OtherDepot);
    let unknown = purchase("500999999", "3/1.00");
    assert_eq!(b.import(DEPOT, &unknown), StatementImport::NoDraft);
    let letter = ["Mitteilung".to_string()];
    assert_eq!(b.import(DEPOT, &letter), StatementImport::NoDraft);
    assert_eq!((b.drafts(DEPOT).len(), b.drafts(OTHER_DEPOT).len()), (1, 1));

    let add = |b: &Bank, at: &str, bytes: &[u8]| {
        b.v.import_depot_statement(b.id(at), "a.pdf".into(), bytes.to_vec())
    };
    assert!(add(&b, DEPOT, b"no pdf").is_err());
    let lines: Vec<&str> = p.iter().map(String::as_str).collect();
    assert!(add(&b, "giro", &glyph_pdf(&lines)).is_err(), "no depot");
    let other_bank = bank("50010517");
    assert!(add(&other_bank, DEPOT, &glyph_pdf(&lines)).is_err());
    let all = b.v.list_all_documents(Default::default()).unwrap();
    assert_eq!(all.len(), 4, "nothing stored on an error");
}

#[test]
fn a_file_already_in_the_vault_is_read_when_it_is_added_to_the_depot() {
    let b = dkb();
    let lines = purchase(DEPOT, "1/1.00");
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    b.v.auto_match_document("a.pdf".into(), glyph_pdf(&refs), None)
        .unwrap();
    assert!(b.drafts(DEPOT).is_empty());
    assert_eq!(b.import(DEPOT, &lines), StatementImport::Draft);
    assert_eq!(b.drafts(DEPOT).len(), 1);
    assert_eq!(b.import(DEPOT, &lines), StatementImport::AlreadyStored);
}

#[test]
fn a_statement_filed_at_the_wrong_depot_moves_to_the_one_it_names() {
    // added at the right depot, and at the wrong one
    for (at, result) in [
        (DEPOT, StatementImport::Draft),
        (OTHER_DEPOT, StatementImport::OtherDepot),
    ] {
        let b = dkb();
        let lines = purchase(DEPOT, "1/1.00");
        let doc = b.file(Some(OTHER_DEPOT), &lines);
        assert!(b.drafts(DEPOT).is_empty());
        assert_eq!(b.import(at, &lines), result);
        assert_eq!(b.drafts(DEPOT)[0].document_id, doc);
        assert_eq!(b.import(at, &lines), StatementImport::AlreadyStored);
        let filed = b.v.list_all_documents(Default::default()).unwrap();
        assert_eq!(filed[0].account_id, Some(b.id(DEPOT)));
    }
}

#[test]
fn a_rejected_statement_deleted_and_added_again_is_offered_again() {
    let b = dkb();
    let lines = purchase(DEPOT, "1/1.00");
    let doc = b.file(Some(DEPOT), &lines);
    b.reject(DEPOT, &[doc]);
    assert_eq!(b.import(DEPOT, &lines), StatementImport::AlreadyStored);
    let copy = [lines.clone(), vec!["Kopie".into()]].concat();
    assert_eq!(b.import(DEPOT, &copy), StatementImport::NoDraft);
    assert!(b.drafts(DEPOT).is_empty(), "the document is still there");
    for d in b.v.list_all_documents(Default::default()).unwrap() {
        b.v.delete_document(d.id).unwrap();
    }
    assert_eq!(b.import(DEPOT, &lines), StatementImport::Draft);
}

#[test]
fn an_approval_is_taken_back_although_its_document_is_deleted() {
    let b = dkb();
    let lines = purchase(DEPOT, "1/1.00");
    let doc = b.file(Some(DEPOT), &lines);
    b.approve(DEPOT, &[doc]);
    b.v.delete_document(doc).unwrap();
    assert_eq!(b.undo(DEPOT, &["1/1.00"]), 1);
    assert!(b.activities(DEPOT).is_empty() && b.drafts(DEPOT).is_empty());
    assert_eq!(b.import(DEPOT, &lines), StatementImport::Draft);
}

#[test]
fn an_approval_taken_back_frees_the_booking_on_the_other_device_too() {
    let (a, b) = (dkb(), dkb());
    a.fetch(&[RemoteTransaction {
        account_ref: "giro".into(),
        external_id: "b1".into(),
        booking_date: "2026-10-07".into(),
        value_date: "2026-10-07".into(),
        amount_cents: -1_001_81,
        currency: "EUR".into(),
        purpose: "Wertpapierkauf".into(),
        ..Default::default()
    }]);
    let doc = a.file(Some(DEPOT), &purchase(DEPOT, "1/1.00"));
    a.approve(DEPOT, &[doc]);
    b.merge(&a);
    assert!(b.activities(DEPOT)[0].cash_transaction_id.is_some());

    a.undo(DEPOT, &["1/1.00"]);
    b.merge(&a);
    assert!(b.activities(DEPOT).is_empty());
    // another statement of the same purchase takes the booking
    let next = b.file(Some(DEPOT), &purchase(DEPOT, "2/1.00"));
    b.approve(DEPOT, &[next]);
    assert!(b.activities(DEPOT)[0].cash_transaction_id.is_some());
}

#[test]
fn taking_back_an_approval_leaves_what_another_device_approved_meanwhile() {
    let (a, b) = (dkb(), dkb());
    let docs = [
        a.file(Some(DEPOT), &purchase(DEPOT, "1/1.00")),
        a.file(Some(DEPOT), &dividend(DEPOT)),
    ];
    b.merge(&a);
    let shown = b.drafts(DEPOT);
    let buy = shown
        .iter()
        .find(|d| d.transaction.direction == SecurityDirection::Buy)
        .unwrap();
    b.approve(DEPOT, &[buy.document_id]);
    // a sync arrives while `a` still shows both drafts
    a.merge(&b);
    let approved = a.approved(DEPOT, &docs);
    assert_eq!(approved, ["beleg:dkb:70000000001"]);
    let depot = a.id(DEPOT);
    let undone = a.v.undo_security_draft_approval(depot, approved).unwrap();
    assert_eq!(undone, 1);
    let left = a.activities(DEPOT);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].external_id, "beleg:dkb:1/1.00");
}

#[test]
fn an_approved_activity_leads_to_its_document_while_that_is_stored() {
    let b = dkb();
    b.fetch(&[RemoteTransaction {
        account_ref: "giro".into(),
        external_id: "b1".into(),
        booking_date: "2026-10-07".into(),
        value_date: "2026-10-07".into(),
        amount_cents: -1_001_81,
        currency: "EUR".into(),
        purpose: "Wertpapierkauf".into(),
        ..Default::default()
    }]);
    // both depots use the number, and the document of one is filed at no account
    let own = b.file(Some(DEPOT), &purchase(DEPOT, "1/1.00"));
    let other = b.file(None, &purchase(OTHER_DEPOT, "1/1.00"));
    assert!(b.sources(DEPOT).is_empty(), "a draft is no activity");
    b.approve(DEPOT, &[own]);
    b.approve(OTHER_DEPOT, &[other]);
    assert_eq!(b.sources(DEPOT), [Some(own)]);
    assert_eq!(b.sources(OTHER_DEPOT), [Some(other)]);

    let booking = b.activities(DEPOT)[0].cash_transaction_id;
    b.v.delete_document(own).unwrap();
    assert_eq!(b.sources(DEPOT), [None], "the activity stays without it");
    assert_eq!(b.activities(DEPOT)[0].cash_transaction_id, booking);
    assert_eq!(b.sources(OTHER_DEPOT), [Some(other)]);
}

#[test]
fn only_the_document_that_says_what_was_approved_is_shown() {
    let b = dkb();
    let approved = b.file(Some(DEPOT), &purchase(DEPOT, "1/1.00"));
    b.approve(DEPOT, &[approved]);
    // the same number, but other units and another price
    let mut changed = replaced(purchase(DEPOT, "1/1.00"), "Stück 2,5", "Stück 5");
    changed = replaced(changed, "400,125 EUR", "200,0625 EUR");
    let changed = b.file(Some(DEPOT), &changed);
    let copy = [purchase(DEPOT, "1/1.00"), vec!["Kopie".into()]].concat();
    let copy = b.file(Some(DEPOT), &copy);
    assert_eq!(b.sources(DEPOT), [Some(approved)]);
    b.v.delete_document(approved).unwrap();
    assert_eq!(b.sources(DEPOT), [Some(copy)]);
    b.v.delete_document(copy).unwrap();
    assert_eq!(b.sources(DEPOT), [None], "{changed} says something else");
}

#[test]
fn an_activity_from_another_device_leads_to_its_document() {
    let (a, b) = (dkb(), dkb());
    let doc = a.file(Some(DEPOT), &purchase(DEPOT, "1/1.00"));
    a.approve(DEPOT, &[doc]);
    b.merge(&a);
    assert!(matches!(b.sources(DEPOT)[..], [Some(_)]));
}

#[test]
fn an_activity_the_bank_lists_has_no_document() {
    let b = dkb();
    let depot = b.id(DEPOT);
    let doc = b.file(Some(DEPOT), &purchase(DEPOT, "1/1.00"));
    let mut listed = b.drafts(DEPOT)[0].transaction.clone();
    listed.external_id = "bank-1".into();
    upsert(&b.v.db().unwrap(), depot, &listed).unwrap();
    b.file(Some(DEPOT), &dividend(DEPOT));
    assert_eq!(b.sources(DEPOT), [None], "{doc} is not its source");
}

/// Id and value of the open drafts, by number and part.
fn open(b: &Bank) -> Vec<(String, i64)> {
    let all = b.drafts(DEPOT).into_iter().map(|d| d.transaction);
    let mut all: Vec<_> = all.map(|t| (t.external_id, t.value_cents)).collect();
    all.sort_by_key(|(id, _)| {
        (
            id.rsplit(':').next().map(String::from),
            id.len(),
            id.clone(),
        )
    });
    all
}

fn ids(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|id| format!("beleg:liste{id}")).collect()
}

#[test]
fn every_activity_of_a_document_is_decided_on_its_own() {
    let b = bank(LIST_BLZ);
    let depot = b.id(DEPOT);
    // an order in three parts, two of them alike, and another order
    let doc = b.file(
        Some(DEPOT),
        &lines(&[
            "Kauf A 2 100",
            "Kauf A 2 100",
            "Kauf A 3 150",
            "Kauf B 1 50",
        ]),
    );
    let all = ids(&[":A", "/2:A", "/3:A", ":B"]);
    let shown: Vec<_> = open(&b).into_iter().map(|(id, _)| id).collect();
    assert_eq!(shown, all);

    let approve = |ids: &[String]| b.v.approve_security_drafts(depot, ids.to_vec()).unwrap();
    assert_eq!(approve(&all[1..2]), all[1..2]);
    assert_eq!(
        b.v.reject_security_drafts(depot, all[2..3].to_vec())
            .unwrap(),
        1
    );
    assert_eq!(open(&b), [(all[0].clone(), 100), (all[3].clone(), 50)]);
    assert_eq!(b.sources(DEPOT), [Some(doc)]);

    // the rejected one comes back alone, and can be rejected alone
    b.v.resort_portal_documents(b.conn).unwrap();
    assert_eq!(open(&b).len(), 3);
    b.v.reject_security_drafts(depot, all[..1].to_vec())
        .unwrap();
    assert_eq!(open(&b), [(all[2].clone(), 150), (all[3].clone(), 50)]);

    assert_eq!(approve(&all), [all[2].clone(), all[3].clone()]);
    assert_eq!(b.activities(DEPOT).len(), 3);
    // taking one back opens only that one
    b.v.undo_security_draft_approval(depot, all[1..2].to_vec())
        .unwrap();
    assert_eq!(open(&b), [(all[1].clone(), 100)]);
}

#[test]
fn a_part_is_never_taken_for_another_number() {
    let b = bank(LIST_BLZ);
    let numbers = [
        "Kauf A 1 10",
        "Kauf A 1 20",
        "Kauf A#2 1 30",
        "Kauf 2:A 1 40",
        "Kauf A/2 1 50",
    ];
    b.file(Some(DEPOT), &lines(&numbers));
    let mut values: Vec<i64> = open(&b).into_iter().map(|(_, v)| v).collect();
    values.sort();
    assert_eq!(values, [10, 20, 30, 40, 50]);
    b.file(Some(DEPOT), &lines(&["Storno A"]));
    assert_eq!(open(&b).len(), 3);
}

#[test]
fn a_document_about_two_depots_counts_for_both() {
    let b = bank(LIST_BLZ);
    let other = format!("Depot {OTHER_DEPOT}");
    b.file(Some(OTHER_DEPOT), &[other.clone(), "Kauf X 1 70".into()]);
    assert_eq!(b.drafts(OTHER_DEPOT).len(), 1);
    // the order of one depot, a cancellation and an order of the other, added at the first
    let file = [
        lines(&["Kauf A 1 10"]),
        vec![other, "Storno X".into(), "Kauf Y 1 80".into()],
    ];
    assert_eq!(b.import(DEPOT, &file.concat()), StatementImport::Draft);
    assert_eq!(open(&b), [(ids(&[":A"])[0].clone(), 10)]);
    let of_other = b.drafts(OTHER_DEPOT);
    assert_eq!(of_other.len(), 1);
    assert_eq!(of_other[0].transaction.value_cents, 80);

    // rejected and the document deleted: another one that names both depots offers it again
    b.v.reject_security_drafts(b.id(OTHER_DEPOT), ids(&[":Y"]))
        .unwrap();
    for d in b.v.list_all_documents(Default::default()).unwrap() {
        b.v.delete_document(d.id).unwrap();
    }
    let file = [
        lines(&["Storno A"]),
        vec![format!("Depot {OTHER_DEPOT}"), "Kauf Y 1 80".into()],
    ];
    assert_eq!(b.import(DEPOT, &file.concat()), StatementImport::OtherDepot);
    assert_eq!((open(&b).len(), b.drafts(OTHER_DEPOT).len()), (0, 1));
}

#[test]
fn several_payments_in_one_document_do_not_hide_each_other() {
    let b = bank(LIST_BLZ);
    b.file(Some(DEPOT), &lines(&["Ertrag A 1 100", "Ertrag B 1 200"]));
    assert_eq!(open(&b).len(), 2);
    let depot = b.id(DEPOT);
    b.v.approve_security_drafts(depot, ids(&[":A"])).unwrap();
    assert_eq!(open(&b), [(ids(&[":B"])[0].clone(), 200)]);
    // another document about the same day is still in doubt
    b.file(Some(DEPOT), &lines(&["Ertrag C 1 300"]));
    assert!(open(&b).is_empty());
}

#[test]
fn documents_that_differ_in_the_parts_of_an_order_give_none() {
    for approved in [false, true] {
        let b = bank(LIST_BLZ);
        let doc = b.file(Some(DEPOT), &lines(&["Kauf A 5 250"]));
        if approved {
            b.approve(DEPOT, &[doc]);
            b.v.delete_document(doc).unwrap();
        }
        b.file(
            Some(DEPOT),
            &lines(&["Kauf A 2 100", "Kauf A 3 150", "Kauf B 1 50"]),
        );
        assert_eq!(open(&b), [(ids(&[":B"])[0].clone(), 50)], "{approved}");
    }
}

#[test]
fn a_cancelled_statement_is_no_draft_whichever_document_comes_first() {
    let order = lines(&["Kauf A 2 100", "Kauf A 3 150", "Kauf AB 1 50"]);
    let cancelled = lines(&["Storno A"]);
    for cancelled_first in [false, true] {
        let b = bank(LIST_BLZ);
        let mut files = [&order, &cancelled];
        if cancelled_first {
            files.reverse();
        }
        let docs = files.map(|f| b.file(Some(DEPOT), f));
        assert_eq!(open(&b), [(ids(&[":AB"])[0].clone(), 50)]);
        // sorting the documents again does not bring it back, deleting the cancellation does
        b.v.resort_portal_documents(b.conn).unwrap();
        assert_eq!(open(&b).len(), 1);
        b.v.delete_document(docs[usize::from(!cancelled_first)])
            .unwrap();
        assert_eq!(open(&b).len(), 3);
    }
}

#[test]
fn a_cancellation_counts_for_its_depot_only_and_finds_it_on_import() {
    let b = bank(LIST_BLZ);
    b.file(Some(DEPOT), &lines(&["Kauf A 2 100"]));
    let other = format!("Depot {OTHER_DEPOT}");
    let of_other = [other.clone(), "Kauf A 2 100".into()];
    b.file(Some(OTHER_DEPOT), &of_other);
    // added at the wrong depot
    let result = b.import(DEPOT, &[other, "Storno A".into()]);
    assert_eq!(result, StatementImport::NoDraft);
    assert_eq!((open(&b).len(), b.drafts(OTHER_DEPOT).len()), (1, 0));
}

#[test]
fn an_approved_activity_stays_when_its_statement_is_cancelled() {
    let b = bank(LIST_BLZ);
    let doc = b.file(Some(DEPOT), &lines(&["Ertrag A 1 100"]));
    b.approve(DEPOT, &[doc]);
    let before = b.activities(DEPOT);
    // cancelled and settled again in one document
    b.file(Some(DEPOT), &lines(&["Storno A", "Ertrag B 1 90"]));
    let after = b.activities(DEPOT);
    assert_eq!(after.len(), 1);
    assert_eq!(
        (after[0].id, after[0].value_cents, &after[0].external_id),
        (before[0].id, 100, &before[0].external_id)
    );
    assert!(open(&b).is_empty(), "nothing on top of the approved one");
    // the user takes it back: only the new one is offered
    let depot = b.id(DEPOT);
    b.v.undo_security_draft_approval(depot, ids(&[":A"]))
        .unwrap();
    assert_eq!(open(&b), [(ids(&[":B"])[0].clone(), 90)]);
}

#[test]
fn a_cancellation_reaches_the_drafts_of_another_device() {
    let (a, b) = (bank(LIST_BLZ), bank(LIST_BLZ));
    a.file(Some(DEPOT), &lines(&["Kauf A 2 100"]));
    b.merge(&a);
    assert_eq!(open(&b).len(), 1);
    a.file(Some(DEPOT), &lines(&["Storno A"]));
    b.merge(&a);
    assert!(open(&b).is_empty());
}

#[test]
fn a_document_with_several_activities_is_imported_once() {
    let b = bank(LIST_BLZ);
    let file = lines(&["Kauf A 2 100", "Kauf A 3 150"]);
    assert_eq!(b.import(DEPOT, &file), StatementImport::Draft);
    b.v.reject_security_drafts(b.id(DEPOT), ids(&[":A"]))
        .unwrap();
    assert_eq!(b.import(DEPOT, &file), StatementImport::AlreadyStored);
    assert_eq!(open(&b), [(ids(&["/2:A"])[0].clone(), 150)]);
    // rejected and the document deleted: added again, both are offered
    for d in b.v.list_all_documents(Default::default()).unwrap() {
        b.v.delete_document(d.id).unwrap();
    }
    assert_eq!(b.import(DEPOT, &file), StatementImport::Draft);
    assert_eq!(open(&b).len(), 2);
}
