//! comdirect distributions from the credits on the settlement account. The wording is the bank's
//! (#1626, #3088), every name, number and amount is made up.

use crate::connectors::{
    FetchResult, RemoteAccount, RemoteHolding, RemoteSecurityTransaction, RemoteTransaction,
    store_fetch,
};
use crate::models::{
    AccountKind, BookingFilter, ConnectorKind, Holding, SecurityDirection, SecurityTransaction,
};
use crate::vault::Vault;
use std::sync::Arc;

const WKN: &str = "A0B1C2";
const ISIN: &str = "IE00B0000000";
/// With gross and tax.
const FULL: &str = "ERTRAEGNISGUTSCHRIFT VOM 14.01.26 DEPOTBESTAND:            100,000 \
                    MUSTERF.WORLD U.ETF DLD A0B1C2             USD 2,90 \
                    Abr.Betrag Brutto 250,00 EUR Steuerabzug 46,16- EUR";
/// Without.
const NET: &str = "ERTRAEGNISGUTSCHRIFT VOM 15.04.26 DEPOTBESTAND:           1100,052 \
                   MUSTERF.WORLD U.ETF DLD A0B1C2             USD 0,498268";

struct Bank {
    _dir: crate::test_support::TempDir,
    v: Arc<Vault>,
    conn: i64,
    kind: ConnectorKind,
}

fn connect(v: &Vault, fints_blz: Option<&str>) -> (ConnectorKind, i64) {
    match fints_blz {
        Some(blz) => {
            let (id, _) = Vault::add_bank_connection_keyed(
                &v.db().unwrap(),
                ConnectorKind::FinTsGeneric,
                &format!("fints:{blz}"),
                Some(blz),
                String::new(),
                "login".into(),
            )
            .unwrap();
            (ConnectorKind::FinTsGeneric, id)
        }
        None => {
            let id = v
                .add_bank_connection(ConnectorKind::Comdirect, String::new(), "login".into())
                .unwrap();
            (ConnectorKind::Comdirect, id)
        }
    }
}

fn bank(fints_blz: Option<&str>) -> Bank {
    let dir = crate::test_support::TempDir::new("girocrab-distribution-credits");
    let path = dir.join("v.db").to_string_lossy().to_string();
    let v = Vault::open(path, vec![8u8; 32]).unwrap();
    let (kind, conn) = connect(&v, fints_blz);
    Bank {
        _dir: dir,
        v,
        conn,
        kind,
    }
}

fn rest() -> Bank {
    bank(None)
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
        balance_cents: 1_000_00,
        balance_date: "2026-05-01".into(),
    }
}

fn booking(id: &str, date: &str, cents: i64, purpose: &str) -> RemoteTransaction {
    RemoteTransaction {
        account_ref: "cash".into(),
        external_id: id.into(),
        booking_date: date.into(),
        value_date: date.into(),
        amount_cents: cents,
        currency: "EUR".into(),
        purpose: purpose.into(),
        ..Default::default()
    }
}

fn position(depot: &str, isin: &str, wkn: &str) -> RemoteHolding {
    RemoteHolding {
        classification: Default::default(),
        direct_crypto: false,
        account_ref: depot.into(),
        holding: Holding {
            isin: isin.into(),
            wkn: wkn.into(),
            name: "Musterfonds World UCITS ETF".into(),
            quantity: 100.0,
            value_cents: 10_000_00,
            ..Default::default()
        },
    }
}

/// A credit close to the day the positions of [`fetch`] are reported for.
fn paid_when_reported() -> RemoteTransaction {
    let text = FULL.replace("14.01.26", "28.04.26");
    booking("b1", "2026-04-29", 203_84, &text)
}

/// The settlement account and `depots`, each holding the security.
fn fetch(depots: &[&str], transactions: Vec<RemoteTransaction>) -> FetchResult {
    let mut accounts = vec![account("cash", AccountKind::Checking)];
    accounts.extend(depots.iter().map(|d| account(d, AccountKind::Brokerage)));
    FetchResult {
        accounts,
        transactions,
        holdings: depots.iter().map(|d| position(d, ISIN, WKN)).collect(),
        holdings_fetched: depots.iter().map(|d| d.to_string()).collect(),
        ..Default::default()
    }
}

impl Bank {
    fn store(&self, data: FetchResult) {
        store_fetch(&self.v, self.kind, self.conn, data).unwrap();
    }

    fn account_id(&self, name: &str) -> i64 {
        account_id(&self.v, name)
    }

    fn of(&self, depot: &str) -> Vec<SecurityTransaction> {
        distributions(&self.v, depot)
    }

    /// Distributions after one fetch of `transactions` with one depot.
    fn after(&self, transactions: Vec<RemoteTransaction>) -> Vec<SecurityTransaction> {
        self.store(fetch(&["depot"], transactions));
        self.of("depot")
    }
}

fn account_id(v: &Vault, name: &str) -> i64 {
    let accounts = v.list_accounts().unwrap();
    accounts.iter().find(|a| a.name == name).unwrap().id
}

fn distributions(v: &Vault, depot: &str) -> Vec<SecurityTransaction> {
    let mut all = v.list_security_transactions(account_id(v, depot)).unwrap();
    all.retain(|t| t.direction == SecurityDirection::Dividend);
    all
}

#[test]
fn both_wordings_count_for_rest_and_fints_with_security_depot_and_year() {
    for blz in [None, Some("20041155")] {
        let b = bank(blz);
        b.store(fetch(
            &["depot"],
            vec![
                booking("b1", "2026-01-15", 203_84, FULL),
                booking("b2", "2026-04-16", 98_28, NET),
            ],
        ));
        let list = b.of("depot");
        assert_eq!(list.len(), 2, "{blz:?}");
        let (net, full) = (&list[0], &list[1]);
        assert_eq!(
            (full.value_cents, full.taxes_cents, full.quantity),
            (250_00, 4_616, 100.0)
        );
        assert_eq!(
            (full.isin.as_str(), full.wkn.as_str(), full.name.as_str()),
            (ISIN, WKN, "Musterfonds World UCITS ETF")
        );
        assert_eq!(full.booking_date, "2026-01-15");
        assert_eq!(full.booking_text, "Erträgnisgutschrift");
        assert!(!full.net_only);
        assert_eq!(
            (net.value_cents, net.taxes_cents, net.quantity),
            (98_28, 0, 1100.052)
        );
        assert_eq!(net.booking_text, "Erträgnisgutschrift (netto)");
        assert!(net.net_only);
        assert!(list.iter().all(|t| t.cash_transaction_id.is_some()));
        // the view's own query: right year, net amount
        let year = |y: &str| {
            b.v.distribution_summary(vec![], format!("{y}-01-01"), format!("{y}-12-31"))
                .unwrap()
        };
        assert_eq!(year("2026")[0].amounts.net_cents, 203_84 + 98_28);
        assert_eq!(year("2026")[0].securities[0].key, ISIN);
        assert!(year("2025").is_empty());
    }
}

#[test]
fn other_banks_are_left_alone() {
    let b = bank(Some("12030000"));
    assert!(
        b.after(vec![booking("b1", "2026-01-15", 203_84, FULL)])
            .is_empty()
    );
}

#[test]
fn events_that_are_no_distribution_stay_out() {
    let tail = "DEPOTBESTAND: 100,000 MUSTERF.WORLD U.ETF DLD A0B1C2";
    for (cents, purpose) in [
        (-12_34, format!("Steuerbelastung auf Vorabpauschale gem. § 18 InvStG {tail} EUR 12,34")),
        (12_34, format!("Steuererstattung auf Vorabpauschale gem. § 18 InvStG {tail} EUR 12,34")),
        (12_34, format!("STEUERERSTATTUNG ERTRAEGNISGUTSCHRIFT VOM 14.01.26 {tail} EUR 0,12")),
        (4947_25, "MUSTERF.WORLD U.ETF WPKNR: A0B1C2 ISIN: IE00B0000000 Abr.Betrag Brutto 5.000,00 EUR Steuerabzug 52,75- EUR".into()),
        (1000_00, format!("TILGUNG VOM 14.01.26 {tail} EUR 100,00")),
        (3_10, "STUECKZINSEN MUSTERANL. 24/30 A0B1C2".into()),
        (1_99, "Abschluss Guthabenzinsen per 31.12.25".into()),
        (12_34, format!("ERTRAEGNISGUTSCHRIFT VOM 14.01.26 {tail} EUR 0,12 THESAURIERUNG")),
        // a coupon is stated in percent
        (52_50, format!("ERTRAEGNISGUTSCHRIFT VOM 14.01.26 {tail} EUR 5,25 %")),
        // no security, no day, not a credit
        (203_84, "ERTRAEGNISGUTSCHRIFT".into()),
        (203_84, "ERTRAEGNISGUTSCHRIFT VOM 14.01.26 DEPOTBESTAND: 100,000".into()),
        (203_84, format!("ERTRAEGNISGUTSCHRIFT {tail} USD 2,90")),
        (-203_84, FULL.into()),
        // the amounts contradict the booking
        (200_00, FULL.into()),
        (300_00, FULL.into()),
        // a tax line in a form no example shows
        (255_00, format!("ERTRAEGNISGUTSCHRIFT VOM 14.01.26 {tail} USD 2,90 Abr.Betrag Brutto 250,00 EUR Steuererstattung 5,00 EUR")),
        (203_84, format!("ERTRAEGNISGUTSCHRIFT VOM 14.01.26 {tail} USD 2,90 Steuer 46,16 EUR")),
    ] {
        let list = rest().after(vec![booking("b1", "2026-01-15", cents, &purpose)]);
        assert!(list.is_empty(), "{purpose}");
    }
}

#[test]
fn a_provisional_booking_counts_once_it_is_booked() {
    let b = rest();
    let hold = booking("pending-hold-comdirect-1", "2026-01-15", 203_84, FULL);
    assert!(b.after(vec![hold]).is_empty());
    assert_eq!(
        b.after(vec![booking("b1", "2026-01-15", 203_84, FULL)])
            .len(),
        1
    );
}

#[test]
fn gross_without_tax_is_complete_only_when_it_was_paid_in_full() {
    let gross = |s: &str| format!("{} {s}", NET);
    for (tail, want) in [
        (
            "Abr.Betrag Brutto 98,28 EUR",
            (98_28, 0, "Erträgnisgutschrift"),
        ),
        (
            "Abr.Betrag Brutto 120,00 EUR",
            (98_28, 0, "Erträgnisgutschrift (netto)"),
        ),
        // another currency than the booking's: nothing to calculate with
        (
            "Abr.Betrag Brutto 106,00 USD Steuerabzug 1,00- USD",
            (98_28, 0, "Erträgnisgutschrift (netto)"),
        ),
    ] {
        let list = rest().after(vec![booking("b1", "2026-04-16", 98_28, &gross(tail))]);
        let t = &list[0];
        assert_eq!(
            (t.value_cents, t.taxes_cents, t.booking_text.as_str()),
            want,
            "{tail}"
        );
    }
}

#[test]
fn a_foreign_currency_account_keeps_its_currency() {
    let mut t = booking("b1", "2026-01-15", 203_84, &FULL.replace(" EUR", " USD"));
    t.currency = "USD".into();
    let list = rest().after(vec![t]);
    assert_eq!(
        (
            list[0].currency.as_str(),
            list[0].value_cents,
            list[0].taxes_cents
        ),
        ("USD", 250_00, 4_616)
    );
}

#[test]
fn fetching_again_and_changing_the_access_never_doubles_a_payment() {
    let mut b = rest();
    const IBAN: &str = "DE00000000000000000001";
    // REST names the account by an id of its own, FinTS by its IBAN
    let on = |account: &str, mut t: RemoteTransaction| {
        t.account_ref = account.into();
        let mut f = fetch(&["depot"], vec![t]);
        f.accounts[0].external_ref = account.into();
        f.accounts[0].iban = IBAN.into();
        f
    };
    b.store(on("cash", booking("rest-1", "2026-01-15", 203_84, FULL)));
    b.store(on("cash", booking("rest-1", "2026-01-15", 203_84, FULL)));
    let first = b.of("depot");
    assert_eq!(first.len(), 1);
    assert!(!first[0].external_id.contains(IBAN));
    // The same account by FinTS: another id, other line breaks, a day later.
    b.v.switch_comdirect_access(b.conn).unwrap();
    b.kind = ConnectorKind::FinTsGeneric;
    let again = FULL.split_whitespace().collect::<Vec<_>>().join(" ");
    b.store(on(IBAN, booking("camt:X/7", "2026-01-16", 203_84, &again)));
    assert_eq!(b.of("depot"), first, "the row stays exactly as it was");
}

#[test]
fn bookings_stored_earlier_are_recognised_by_the_next_fetch_and_stay_untouched() {
    let b = rest();
    // Stored by a version without these rules: the rows of the first fetch go.
    b.after(vec![
        booking("b1", "2026-01-15", 203_84, FULL),
        booking("b2", "2026-04-16", 98_28, NET),
    ]);
    b.v.db()
        .unwrap()
        .execute("DELETE FROM security_transactions", [])
        .unwrap();
    let cash = b.account_id("cash");
    let page = || {
        let filter = BookingFilter {
            account_ids: vec![cash],
            ..Default::default()
        };
        b.v.list_transactions(filter).unwrap()
    };
    let note = page().transactions[0].id;
    b.v.update_transaction_note(note, "meine Notiz".into())
        .unwrap();
    let (rows, balance) = (format!("{:?}", page().transactions), balance(&b.v, cash));
    // two fetches that bring nothing new
    let first = b.after(vec![]);
    assert_eq!(first.len(), 2);
    assert_eq!(b.after(vec![]), first);
    assert_eq!(format!("{:?}", page().transactions), rows);
    assert_eq!(self::balance(&b.v, cash), balance);
}

fn balance(v: &Vault, id: i64) -> i64 {
    let accounts = v.list_accounts().unwrap();
    accounts.iter().find(|a| a.id == id).unwrap().balance_cents
}

#[test]
fn a_reversal_removes_the_payment_until_it_is_paid_again() {
    let b = rest();
    let paid = booking("b1", "2026-01-15", 203_84, FULL);
    assert_eq!(b.after(vec![paid.clone()]).len(), 1);
    let storno = booking("b2", "2026-01-20", -203_84, &format!("STORNO {FULL}"));
    assert!(b.after(vec![storno]).is_empty());
    assert!(
        b.after(vec![paid]).is_empty(),
        "fetched again, still reversed"
    );
    let list = b.after(vec![booking("b3", "2026-01-22", 203_84, FULL)]);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].booking_date, "2026-01-22");
}

#[test]
fn a_reversal_takes_back_the_payment_of_the_day_it_names() {
    let b = rest();
    let of = |day: &str| FULL.replace("14.01.26", day);
    let list = b.after(vec![
        booking("b1", "2026-01-15", 203_84, FULL),
        booking("b2", "2026-04-16", 203_84, &of("15.04.26")),
        booking("b3", "2026-04-20", -203_84, &format!("STORNO {FULL}")),
    ]);
    let dates: Vec<_> = list.iter().map(|t| t.booking_date.as_str()).collect();
    assert_eq!(dates, ["2026-04-16"]);
}

/// Two reversals that name no day take back two payments, the same one from two sources only one.
#[test]
fn every_reversal_takes_back_one_payment() {
    let april = FULL.replace("14.01.26", "15.04.26");
    let storno = |id: &str, date: &str| booking(id, date, -203_84, "STORNO A0B1C2");
    for (second, left) in [("2026-04-21", 0), ("2026-04-20", 1)] {
        let b = rest();
        let list = b.after(vec![
            booking("b1", "2026-01-15", 203_84, FULL),
            booking("b2", "2026-04-16", 203_84, &april),
            storno("b3", "2026-04-20"),
            storno("b4", second),
        ]);
        assert_eq!(list.len(), left, "{second}");
    }
    // one that names its day never moves on to another payment
    let b = rest();
    let text = format!("STORNO {april}");
    let list = b.after(vec![
        booking("b1", "2026-01-15", 203_84, FULL),
        booking("b2", "2026-04-16", 203_84, &april),
        booking("b3", "2026-04-20", -203_84, &text),
        booking("b4", "2026-04-21", -203_84, &text),
    ]);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].booking_date, "2026-01-15");
}

#[test]
fn a_deleted_booking_takes_its_distribution_along_an_edited_one_does_not() {
    let b = rest();
    b.after(vec![booking("b1", "2026-01-15", 203_84, FULL)]);
    let sql = |s: &str| b.v.db().unwrap().execute(s, []).unwrap();
    sql("UPDATE transactions SET purpose = 'Dividende', text_ms = 1");
    assert_eq!(b.after(vec![]).len(), 1);
    sql("UPDATE transactions SET deleted_ms = 1");
    assert!(b.after(vec![]).is_empty());
}

#[test]
fn the_depot_must_be_certain() {
    // both depots hold the security
    let b = rest();
    let paid = || vec![booking("b1", "2026-01-15", 203_84, FULL)];
    b.store(fetch(&["depot", "depot 2"], paid()));
    assert!(b.of("depot").is_empty() && b.of("depot 2").is_empty());

    // only the second one does, but nothing tells that it already did then
    let b = rest();
    let mut f = fetch(&["depot", "depot 2"], paid());
    f.holdings.remove(0);
    b.store(f.clone());
    assert!(b.of("depot").is_empty() && b.of("depot 2").is_empty());
    // its trades do: up to the day they add up to the units paid for, or since then
    let trade = |id: &str, day: &str, direction, quantity| RemoteSecurityTransaction {
        account_ref: "depot 2".into(),
        external_id: id.into(),
        cash_external_id: String::new(),
        transaction: SecurityTransaction {
            booking_date: day.into(),
            isin: ISIN.into(),
            wkn: WKN.into(),
            direction,
            quantity,
            value_cents: 1_000_00,
            ..Default::default()
        },
    };
    use SecurityDirection::{Buy, Other, Sell};
    for (trades, held, want) in [
        (vec![("2025-12-01", Buy, 100.0)], 100.0, 1),
        // the list starts late, but before the payment
        (
            vec![("2025-12-01", Buy, 5.0), ("2026-02-01", Buy, 7.0)],
            107.0,
            1,
        ),
        (
            vec![("2025-12-01", Buy, 5.0), ("2026-02-01", Sell, 60.0)],
            40.0,
            1,
        ),
        // came in after the payment
        (vec![("2026-02-01", Buy, 100.0)], 100.0, 0),
        (vec![("2026-02-01", Other, 100.0)], 100.0, 0),
        // more is held than the list explains: it starts late
        (vec![("2025-12-01", Buy, 100.0)], 200.0, 0),
        // held then, but not as many
        (vec![("2025-12-01", Buy, 5.0)], 5.0, 0),
    ] {
        let b = rest();
        let mut f = f.clone();
        f.holdings[0].holding.quantity = held;
        let rows = trades.iter().enumerate();
        f.security_transactions = rows
            .map(|(i, (day, d, units))| trade(&i.to_string(), day, *d, *units))
            .collect();
        b.store(f);
        assert!(b.of("depot").is_empty());
        assert_eq!(b.of("depot 2").len(), want, "{trades:?}");
    }

    // paid while the bank reports the position there
    let b = rest();
    let now = || vec![paid_when_reported()];
    let mut f = fetch(&["depot", "depot 2"], now());
    f.holdings.remove(0);
    b.store(f);
    assert!(b.of("depot").is_empty());
    assert_eq!(b.of("depot 2").len(), 1);
    // bought there only after the day of the payment: the other depot may have been paid
    for (day, want) in [("2026-04-29", 0), ("2026-04-20", 1)] {
        let b = rest();
        let mut f = fetch(&["depot", "depot 2"], now());
        f.holdings.remove(0);
        f.security_transactions = vec![trade("t", day, Buy, 100.0)];
        b.store(f);
        assert!(b.of("depot").is_empty());
        assert_eq!(b.of("depot 2").len(), want, "{day}");
    }
    // it moves to the first later: the payment stays where it was
    let mut f = fetch(&["depot", "depot 2"], vec![]);
    f.holdings.remove(1);
    b.store(f);
    assert!(b.of("depot").is_empty());
    assert_eq!(b.of("depot 2").len(), 1);

    // sold before the first fetch: one depot leaves no doubt, two do
    for (depots, want) in [(&["depot"][..], 1), (&["depot", "depot 2"][..], 0)] {
        let b = rest();
        let mut f = fetch(depots, paid());
        f.holdings.clear();
        b.store(f);
        assert_eq!(b.of("depot").len(), want, "{depots:?}");
        assert!(
            b.of("depot")
                .iter()
                .all(|t| t.isin.is_empty() && t.wkn == WKN)
        );
    }

    // a depot of another login does not count, nor does a login without one
    let b = rest();
    b.store(fetch(&[], paid()));
    let (kind, other) = connect(&b.v, Some("12030000"));
    store_fetch(&b.v, kind, other, {
        let mut f = fetch(&["depot"], vec![]);
        f.accounts.remove(0);
        f
    })
    .unwrap();
    b.store(fetch(&[], vec![]));
    assert!(b.of("depot").is_empty());
}

/// The other depot was never taken into the vault: it may be the one that was paid.
#[test]
fn a_depot_left_out_of_the_selection_leaves_doubt() {
    for (chosen, want) in [
        (vec!["cash", "depot"], 0),
        (vec!["cash", "depot", "depot 2"], 1),
    ] {
        let b = rest();
        let both = || {
            let mut f = fetch(&["depot", "depot 2"], vec![paid_when_reported()]);
            f.holdings.pop();
            f
        };
        b.store(FetchResult {
            confirm_new_accounts: true,
            ..both()
        });
        let chosen = chosen.into_iter().map(String::from).collect();
        b.v.clone()
            .set_connection_account_choices(b.conn, chosen)
            .unwrap();
        b.store(both());
        assert_eq!(b.of("depot").len(), want);
    }
}

#[test]
fn the_isin_comes_from_a_trade_when_the_positions_lack_it() {
    let b = rest();
    let mut f = fetch(
        &["depot"],
        vec![
            booking(
                "b0",
                "2025-12-01",
                -500_00,
                "MUSTERF.WORLD U.ETF WPKNR: A0B1C2  ISIN: IE00B0000000",
            ),
            booking("b1", "2026-01-15", 203_84, FULL),
        ],
    );
    f.holdings.clear();
    b.store(f);
    assert_eq!(b.of("depot")[0].isin, ISIN);
}

#[test]
fn a_wkn_glued_to_the_name_counts_only_for_a_known_security() {
    let glued = FULL.replace("DLD A0B1C2", "DLDA0B1C2");
    let b = rest();
    assert_eq!(
        b.after(vec![booking("b1", "2026-01-15", 203_84, &glued)])[0].wkn,
        WKN
    );
    let b = rest();
    let mut f = fetch(
        &["depot"],
        vec![booking("b1", "2026-01-15", 203_84, &glued)],
    );
    f.holdings.clear();
    b.store(f);
    assert!(b.of("depot").is_empty());
}

#[test]
fn a_distribution_the_bank_reports_itself_is_not_doubled() {
    let b = rest();
    let mut f = fetch(&["depot"], vec![booking("b1", "2026-01-15", 203_84, FULL)]);
    f.security_transactions.push(RemoteSecurityTransaction {
        account_ref: "depot".into(),
        external_id: "own".into(),
        cash_external_id: "b1".into(),
        transaction: SecurityTransaction {
            booking_date: "2026-01-15".into(),
            isin: ISIN.into(),
            direction: SecurityDirection::Dividend,
            value_cents: 250_00,
            taxes_cents: 4_616,
            ..Default::default()
        },
    });
    b.store(f);
    let ids: Vec<_> = b.of("depot").into_iter().map(|t| t.external_id).collect();
    assert_eq!(ids, ["own"]);
}

/// A distribution row of another source, without a link to its cash booking.
fn reported(value: i64, day: &str) -> RemoteSecurityTransaction {
    RemoteSecurityTransaction {
        account_ref: "depot".into(),
        external_id: "own".into(),
        cash_external_id: String::new(),
        transaction: SecurityTransaction {
            booking_date: day.into(),
            isin: ISIN.into(),
            direction: SecurityDirection::Dividend,
            value_cents: value,
            taxes_cents: 4_616,
            ..Default::default()
        },
    }
}

#[test]
fn a_distribution_reported_without_a_link_is_not_doubled_whenever_it_comes() {
    let ids = |b: &Bank| -> Vec<_> {
        let list = b.of("depot").into_iter();
        list.map(|t| (t.external_id, t.cash_transaction_id.is_some()))
            .collect()
    };
    let paid = || vec![booking("b1", "2026-01-15", 203_84, FULL)];
    let with = |paid: Vec<RemoteTransaction>, value: i64, day: &str| {
        let mut f = fetch(&["depot"], paid);
        f.security_transactions.push(reported(value, day));
        f
    };
    // together, and long after the credit has its row
    let b = rest();
    b.store(with(paid(), 250_00, "2026-01-15"));
    assert_eq!(ids(&b), [("own".to_string(), true)]);
    let b = rest();
    assert_eq!(b.after(paid()).len(), 1);
    b.store(with(vec![], 250_00, "2026-01-15"));
    assert_eq!(ids(&b), [("own".to_string(), true)]);
    b.store(with(vec![], 250_00, "2026-01-15"));
    assert_eq!(b.of("depot").len(), 1);

    // another amount or day is another payment
    for (value, day) in [(251_00, "2026-01-15"), (250_00, "2026-02-15")] {
        let b = rest();
        b.store(with(paid(), value, day));
        assert_eq!(b.of("depot").len(), 2, "{value} {day}");
    }
}

#[test]
fn the_same_credit_on_two_accounts_is_two_payments_and_a_reversal_takes_back_its_own() {
    let b = rest();
    let on = |account: &str, id: &str, date: &str, cents: i64, text: &str| {
        let mut t = booking(id, date, cents, text);
        t.account_ref = account.into();
        t
    };
    let store = |list: Vec<RemoteTransaction>| {
        let mut f = fetch(&["depot"], list);
        f.accounts.push(account("cash 2", AccountKind::Checking));
        b.store(f);
        b.of("depot")
    };
    let both = || {
        vec![
            on("cash", "b1", "2026-01-15", 203_84, FULL),
            on("cash 2", "c1", "2026-01-15", 203_84, FULL),
        ]
    };
    let list = store(both());
    assert_eq!(list.len(), 2);
    assert_ne!(list[0].cash_transaction_id, list[1].cash_transaction_id);
    assert_eq!(store(both()), list);
    // a debit that does not call itself a reversal is none
    assert_eq!(
        store(vec![on("cash 2", "c2", "2026-01-20", -203_84, FULL)]),
        list
    );
    let storno = format!("STORNO {FULL}");
    let left = store(vec![on("cash 2", "c3", "2026-01-20", -203_84, &storno)]);
    assert_eq!(left.len(), 1);
    let cash = b.account_id("cash");
    let of: i64 =
        b.v.db()
            .unwrap()
            .query_row(
                "SELECT account_id FROM transactions WHERE id = ?1",
                [left[0].cash_transaction_id],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(of, cash);
}

/// Two equal payments on two accounts: which of them a device knows changes nothing in the id.
#[test]
fn the_id_of_a_payment_does_not_depend_on_the_other_accounts() {
    let paid = |accounts: &[&str]| {
        let list = accounts.iter().map(|a| {
            let mut t = booking(&format!("on {a}"), "2026-01-15", 203_84, FULL);
            t.account_ref = a.to_string();
            t
        });
        let mut f = fetch(&["depot"], list.collect());
        f.accounts.push(account("cash 2", AccountKind::Checking));
        f
    };
    let ids = |b: &Bank| -> Vec<String> {
        let list = b.of("depot").into_iter();
        list.map(|t| t.external_id).collect()
    };
    let only = |account: &str| {
        let b = rest();
        b.store(paid(&[account]));
        let [id] = ids(&b).try_into().unwrap();
        id
    };
    let (first, second) = (only("cash"), only("cash 2"));
    for (gone, left) in [("cash", &second), ("cash 2", &first)] {
        let b = rest();
        b.store(paid(&["cash", "cash 2"]));
        assert_eq!(ids(&b).len(), 2);
        b.v.db()
            .unwrap()
            .execute(
                "UPDATE transactions SET deleted_ms = 1 WHERE external_id = ?1",
                [format!("on {gone}")],
            )
            .unwrap();
        b.store(paid(&[]));
        assert_eq!(ids(&b), *std::slice::from_ref(left), "without {gone}");
    }

    assert_ne!(first, second);

    // each device knows one of them, then they merge
    let (a, b) = (rest(), rest());
    a.store(paid(&["cash"]));
    b.store(paid(&["cash 2"]));
    let path = a._dir.join("copy.db").to_string_lossy().to_string();
    b.v.write_snapshot(path.clone()).unwrap();
    a.v.merge_other_vault(path, vec![8u8; 32]).unwrap();
    a.store(paid(&[]));
    let mut both = ids(&a);
    both.sort();
    let mut want = [first, second];
    want.sort();
    assert_eq!(both, want);
}

/// The IBAN changes the id of the payment. The row keeps its depot although the security has moved
/// since, and two devices end up with the one row.
#[test]
fn an_iban_that_comes_later_changes_the_id_and_nothing_else() {
    let holding = |depot: usize, paid: Vec<RemoteTransaction>| {
        let mut f = fetch(&["depot", "depot 2"], paid);
        f.holdings.remove(1 - depot);
        f
    };
    let (a, b) = (rest(), rest());
    a.store(holding(0, vec![paid_when_reported()]));
    let [first] = a.of("depot").try_into().unwrap();
    let merge = |from: &Bank, into: &Bank| {
        let path = from._dir.join("copy.db").to_string_lossy().to_string();
        let _ = std::fs::remove_file(&path);
        from.v.write_snapshot(path.clone()).unwrap();
        into.v.merge_other_vault(path, vec![8u8; 32]).unwrap();
    };
    merge(&a, &b);

    let cash = a.account_id("cash");
    a.v.set_account_iban(cash, "DE89370400440532013000".into())
        .unwrap();
    // moved to the other depot and bought more: a new search would find no depot
    let moved = || {
        let mut f = holding(1, vec![]);
        f.holdings[0].holding.quantity = 150.0;
        f.accounts
            .iter_mut()
            .for_each(|a| a.balance_date = "2026-06-01".into());
        f
    };
    a.store(moved());
    let [now] = a.of("depot").try_into().unwrap();
    assert_ne!(now.external_id, first.external_id);
    let without_id = |t: &SecurityTransaction| SecurityTransaction {
        id: 0,
        external_id: String::new(),
        ..t.clone()
    };
    assert_eq!(without_id(&now), without_id(&first));

    for _ in 0..2 {
        merge(&a, &b);
        merge(&b, &a);
        a.store(moved());
        b.store(moved());
    }
    for bank in [&a, &b] {
        let [row] = bank.of("depot").try_into().unwrap();
        assert_eq!(row.external_id, now.external_id);
        assert!(bank.of("depot 2").is_empty());
    }
}

/// The booking that gave the row its day still does under the new id.
#[test]
fn an_iban_that_comes_later_does_not_move_the_day() {
    let b = rest();
    b.after(vec![booking("b1", "2025-12-31", 203_84, FULL)]);
    b.after(vec![booking("b2", "2026-01-02", 203_84, FULL)]);
    let day = |b: &Bank| -> Vec<String> {
        let list = b.of("depot").into_iter();
        list.map(|t| t.booking_date).collect()
    };
    assert_eq!(day(&b), ["2025-12-31"]);
    b.v.set_account_iban(b.account_id("cash"), "DE89370400440532013000".into())
        .unwrap();
    b.after(vec![]);
    assert_eq!(day(&b), ["2025-12-31"]);
}

/// The amounts stay the same when the bank adds that nothing was withheld; the other device has
/// to learn it all the same.
#[test]
fn a_breakdown_that_changes_no_amount_reaches_the_other_device() {
    let (a, b) = (rest(), rest());
    let merge = |from: &Bank, into: &Bank| {
        let path = from._dir.join("copy.db").to_string_lossy().to_string();
        let _ = std::fs::remove_file(&path);
        from.v.write_snapshot(path.clone()).unwrap();
        into.v.merge_other_vault(path, vec![8u8; 32]).unwrap();
    };
    a.after(vec![booking("b1", "2026-04-16", 98_28, NET)]);
    merge(&a, &b);
    assert!(b.of("depot")[0].net_only);
    let text = format!("{NET} Abr.Betrag Brutto 98,28 EUR");
    a.after(vec![booking("b2", "2026-04-16", 98_28, &text)]);
    assert!(!a.of("depot")[0].net_only);
    merge(&a, &b);
    assert!(!b.of("depot")[0].net_only);
}

/// Amount and day alone linked the dividend of another security to the credit.
#[test]
fn a_dividend_of_another_security_does_not_stand_for_the_payment() {
    const OTHER: &str = "IE00B0000001";
    let b = rest();
    let mut f = fetch(&["depot"], vec![booking("b1", "2026-01-15", 203_84, FULL)]);
    let mut own = reported(250_00, "2026-01-15");
    own.transaction.isin = OTHER.into();
    own.transaction.wkn = "A0B1C3".into();
    f.security_transactions.push(own);
    b.store(f);
    let isins = |b: &Bank| -> Vec<String> {
        let mut list: Vec<_> = b.of("depot").into_iter().map(|t| t.isin).collect();
        list.sort();
        list
    };
    assert_eq!(isins(&b), [ISIN, OTHER]);
    // its own credit comes later and finds it
    let text = FULL.replace(WKN, "A0B1C3");
    b.after(vec![booking("b2", "2026-01-15", 203_84, &text)]);
    assert_eq!(isins(&b), [ISIN, OTHER]);
    let list = b.of("depot");
    assert!(list[0].cash_transaction_id.is_some() && list[1].cash_transaction_id.is_some());
    assert_ne!(list[0].cash_transaction_id, list[1].cash_transaction_id);
}

/// Two devices fetch the same payment on different ways and merge back and forth; a reversal
/// seen by one of them reaches the other.
#[test]
fn merged_devices_keep_one_row_per_payment() {
    let a = rest();
    let b = bank(Some("20041155"));
    a.after(vec![booking("rest-1", "2026-01-15", 203_84, FULL)]);
    let path = a._dir.join("copy.db").to_string_lossy().to_string();
    let merge = |from: &Bank, into: &Bank| {
        let _ = std::fs::remove_file(&path);
        from.v.write_snapshot(path.clone()).unwrap();
        into.v
            .merge_other_vault(path.clone(), vec![8u8; 32])
            .unwrap();
    };
    // the second device starts as a copy of the first
    merge(&a, &b);
    let conn: i64 =
        b.v.db()
            .unwrap()
            .query_row(
                "SELECT connection_id FROM accounts WHERE name = 'depot'",
                [],
                |r| r.get(0),
            )
            .unwrap();
    let on_b = |t: Vec<RemoteTransaction>| {
        store_fetch(&b.v, ConnectorKind::Comdirect, conn, fetch(&["depot"], t)).unwrap();
    };
    on_b(vec![booking("camt:X/7", "2026-01-16", 203_84, FULL)]);
    merge(&b, &a);
    merge(&a, &b);
    a.after(vec![]);
    assert_eq!(a.of("depot").len(), 1);
    assert_eq!(b.of("depot").len(), 1);
    on_b(vec![booking(
        "camt:X/8",
        "2026-01-20",
        -203_84,
        &format!("STORNO {FULL}"),
    )]);
    assert!(b.of("depot").is_empty());
    merge(&b, &a);
    assert!(a.of("depot").is_empty());
    a.after(vec![]);
    assert!(a.of("depot").is_empty());
}

/// The vault as a version without these rules left it: the bookings alone.
fn before_the_rules(b: &Bank) {
    b.v.db()
        .unwrap()
        .execute_batch(
            "DELETE FROM security_transactions; DELETE FROM settings WHERE key = 'activities.version'",
        )
        .unwrap();
}

fn reopen(b: Bank) -> Bank {
    let Bank {
        _dir,
        v,
        conn,
        kind,
    } = b;
    drop(v);
    let v = Vault::open(_dir.join("v.db").to_string_lossy().into(), vec![8u8; 32]).unwrap();
    Bank {
        _dir,
        v,
        conn,
        kind,
    }
}

/// Every row with its stamps, so a silent rewrite shows as well.
fn stamps(v: &Vault) -> Vec<(i64, String, i64, Option<i64>)> {
    v.db()
        .unwrap()
        .prepare(
            "SELECT id, external_id, changed_ms, deleted_ms FROM security_transactions ORDER BY id",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn stored_bookings_count_when_the_vault_opens_and_opening_again_changes_nothing() {
    let b = rest();
    let all = vec![
        booking("b1", "2026-01-15", 203_84, FULL),
        booking("b2", "2026-04-16", 98_28, NET),
    ];
    b.after(all);
    before_the_rules(&b);
    let b = reopen(b);
    assert_eq!(b.of("depot").len(), 2);
    let first = stamps(&b.v);
    let b = reopen(b);
    assert_eq!(stamps(&b.v), first);
    b.after(vec![]);
    assert_eq!(stamps(&b.v), first, "a fetch finds the same rows");
    // even when the marker is gone, as after a merge into a fresh vault
    b.v.db()
        .unwrap()
        .execute("DELETE FROM settings WHERE key = 'activities.version'", [])
        .unwrap();
    assert_eq!(stamps(&reopen(b).v), first);
}

/// Version 3 changed the rules of another bank only: those of version 1 do not run again.
#[test]
fn an_update_runs_only_the_rules_that_are_new() {
    let b = rest();
    b.after(vec![booking("b1", "2026-01-15", 203_84, FULL)]);
    before_the_rules(&b);
    b.v.set_setting("activities.version".into(), "1".into())
        .unwrap();
    let b = reopen(b);
    assert!(b.of("depot").is_empty());
    let version = b.v.get_setting("activities.version".into()).unwrap();
    assert_eq!(version.as_deref(), Some("8"));
}

#[test]
fn stored_bookings_count_after_a_restore() {
    let b = rest();
    b.after(vec![booking("b1", "2026-01-15", 203_84, FULL)]);
    before_the_rules(&b);
    let backup = b._dir.join("backup").to_string_lossy().to_string();
    b.v.write_backup(backup.clone(), "geheim-123".into())
        .unwrap();
    let other = rest();
    other.v.restore_backup(backup, "geheim-123".into()).unwrap();
    assert_eq!(other.of("depot").len(), 1);
}

/// Both devices update on their own and read the same old bookings.
#[test]
fn two_devices_that_read_their_old_bookings_keep_one_row_per_payment() {
    let a = rest();
    a.after(vec![
        booking("b1", "2026-01-15", 203_84, FULL),
        booking("b2", "2026-04-16", 98_28, NET),
    ]);
    before_the_rules(&a);
    let merge = |from: &Bank, into: &Bank| {
        let path = from._dir.join("copy.db").to_string_lossy().to_string();
        let _ = std::fs::remove_file(&path);
        from.v.write_snapshot(path.clone()).unwrap();
        into.v.merge_other_vault(path, vec![8u8; 32]).unwrap();
    };
    let b = rest();
    merge(&a, &b);
    before_the_rules(&b);
    let (a, b) = (reopen(a), reopen(b));
    assert_eq!((a.of("depot").len(), b.of("depot").len()), (2, 2));
    for _ in 0..2 {
        merge(&a, &b);
        merge(&b, &a);
    }
    let (on_a, on_b) = (stamps(&a.v), stamps(&b.v));
    assert_eq!((on_a.len(), on_b.len()), (2, 2));
    // nothing left to exchange, and opening does not start it again
    let (a, b) = (reopen(a), reopen(b));
    merge(&a, &b);
    merge(&b, &a);
    assert_eq!((stamps(&a.v), stamps(&b.v)), (on_a, on_b));
}
