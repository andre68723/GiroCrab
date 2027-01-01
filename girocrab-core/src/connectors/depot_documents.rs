//! Depot activity a bank only states in its PDF statements (#2250).
//!
//! [`read_new`] reads each stored PDF of such a login once and remembers what it says. It becomes a
//! draft ([`drafts`]): the user approves it, which makes it an activity of the depot, or rejects it.
//! Nothing is entered without that approval.
//!
//! A draft is the document itself plus the facts read from it, so it goes with the document. The
//! decision is a row in `security_transactions` under [`Statement::external_id`]: a live one
//! (approved) or a deleted one (rejected). It therefore reaches the user's other devices, which read
//! the same document for themselves.
//!
//! When in doubt there is no draft: a missing one is visible, a wrong one is easily approved.

mod dkb;

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};
use crate::i18n::tr;
use crate::models::{
    ConnectorKind, SecurityDirection, SecurityDraft, SecurityTransaction, StatementImport,
};
use crate::security_transactions::{link_cash_bookings, upsert, withdraw};

/// `external_id` prefix of approved and rejected activities. No other code writes them.
const ID_PREFIX: &str = "beleg:";
/// Setting per document: what was read from it. Goes with the document (`documents::remove_stored`).
pub(crate) const READ_KEY: &str = "doc.depot_activity.";
/// Raise it when a parser learns something: every document is read again.
const READ_VERSION: u32 = 6;

/// How one bank words its statements. A bank gets a parser only with real, anonymised examples.
struct StatementRule {
    /// Names the bank in [`Statement::external_id`].
    bank: &'static str,
    /// What the text of a PDF says, nothing unless every part is there and the amounts add up.
    /// The text comes with its line breaks, as [`crate::pdf_text::extract`] returns it: a new line
    /// for each piece the file positions, so one printed row may be several lines. A parser that
    /// does not need the lines collapses the white space itself.
    parse: fn(text: &str) -> Told,
}

impl StatementRule {
    fn read(&self, pdf: &[u8]) -> Told {
        let mut told = (self.parse)(&crate::pdf_text::extract(pdf));
        for i in 0..told.statements.len() {
            let (before, rest) = told.statements.split_at_mut(i);
            let same = |s: &&Statement| s.is_about(&rest[0].depot, &rest[0].number);
            rest[0].part = before.iter().filter(same).count() as u32;
        }
        told
    }
}

/// What one document says.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
struct Told {
    /// Each entry becomes a draft of its own. Partial executions of one order keep its number:
    /// several entries of one document with the same number are told apart by their order.
    statements: Vec<Statement>,
    /// Statements that no longer count, all parts of them. Their drafts go, whichever document is
    /// read first; what the user approved stays.
    cancelled: Vec<Cancelled>,
}

impl Told {
    /// The depots it names, without leading zeros.
    fn depots(&self) -> Vec<&str> {
        let mut all: Vec<&str> = (self.statements.iter().map(|s| s.depot.as_str()))
            .chain(self.cancelled.iter().map(|c| c.depot.as_str()))
            .map(bare)
            .collect();
        all.sort_unstable();
        all.dedup();
        all
    }
}

/// The statement a document takes back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Cancelled {
    /// Two depots may use the same number.
    depot: String,
    /// [`Statement::number`] as the cancelled statement has it.
    number: String,
}

/// What a statement says.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Statement {
    /// The bank's own number of the order or payment.
    number: String,
    /// How many entries of the document with this number come before it. Set after parsing.
    part: u32,
    depot: String,
    direction: String,
    booking_date: String,
    settlement_date: String,
    isin: String,
    wkn: String,
    name: String,
    quantity: f64,
    price_cents: i64,
    value_cents: i64,
    fees_cents: i64,
    taxes_cents: i64,
    fx_rate: Option<f64>,
    booking_text: String,
}

/// The stored result of reading one document.
#[derive(Serialize, Deserialize)]
struct Read {
    version: u32,
    /// Size of the file it was read from: another file under this id is read again.
    size: i64,
    told: Told,
    /// [`key`] of those offered again although they were rejected ([`read_again`]).
    again: Vec<String>,
}

impl Statement {
    fn external_id(&self, rule: &StatementRule) -> String {
        // the part comes before the number: that may hold any character
        match self.part {
            0 => format!("{ID_PREFIX}{}:{}", rule.bank, self.number),
            n => format!("{ID_PREFIX}{}/{}:{}", rule.bank, n + 1, self.number),
        }
    }

    fn key(&self, rule: &StatementRule) -> String {
        key(&self.depot, &self.external_id(rule))
    }

    fn is_about(&self, depot: &str, number: &str) -> bool {
        bare(&self.depot) == bare(depot) && self.number == number
    }

    /// Whether `activity` was approved from a statement with this content.
    fn says(&self, activity: &SecurityTransaction) -> bool {
        self.isin == activity.isin
            && self.direction == activity.direction.as_str()
            && self.booking_date == activity.booking_date
            && self.settlement_date == activity.settlement_date
            && (self.quantity - activity.quantity).abs() < 1e-6
            && (self.price_cents, self.value_cents) == (activity.price_cents, activity.value_cents)
            && (self.fees_cents, self.taxes_cents) == (activity.fees_cents, activity.taxes_cents)
    }

    fn transaction(&self, external_id: String, name: Option<String>) -> SecurityTransaction {
        SecurityTransaction {
            external_id,
            booking_date: self.booking_date.clone(),
            settlement_date: self.settlement_date.clone(),
            isin: self.isin.clone(),
            wkn: self.wkn.clone(),
            name: name.unwrap_or_else(|| self.name.clone()),
            direction: SecurityDirection::from_db(&self.direction),
            quantity: self.quantity,
            price_cents: self.price_cents,
            currency: "EUR".into(),
            value_cents: self.value_cents,
            fees_cents: self.fees_cents,
            taxes_cents: self.taxes_cents,
            fx_rate: self.fx_rate,
            booking_text: self.booking_text.clone(),
            ..Default::default()
        }
    }
}

/// The rule of a login; `None` for every bank without examples.
fn rule_for(connector: &str) -> Option<StatementRule> {
    match ConnectorKind::fints_blz(connector) {
        Some(super::fints::mailbox::DKB_BLZ) => Some(dkb::RULE),
        #[cfg(test)]
        Some(tests::LIST_BLZ) => Some(tests::LIST_RULE),
        _ => None,
    }
}

/// Names a draft within a login, where two depots may use the same number.
fn key(depot: &str, external_id: &str) -> String {
    format!("{}:{external_id}", bare(depot))
}

/// Whether `external_id` is the statement `number` or one of its parts.
fn is_part(external_id: &str, number: &str) -> bool {
    external_id
        .strip_prefix(ID_PREFIX)
        .and_then(|id| id.split_once(':'))
        .is_some_and(|(_, n)| n == number)
}

/// Without the leading zeros a bank may or may not print.
fn bare(number: &str) -> &str {
    number.trim().trim_start_matches('0')
}

fn connector_of(conn: &Connection, connection_id: i64) -> CoreResult<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT connector FROM bank_connections WHERE id = ?1 AND deleted_ms IS NULL",
            [connection_id],
            |r| r.get(0),
        )
        .optional()?)
}

/// Reads the PDFs of a login that were not read yet, also those filed at no account: a statement
/// names its depot. Running it again reads nothing twice.
pub(super) fn read_new(conn: &Connection, connection_id: i64) -> CoreResult<()> {
    let rule = connector_of(conn, connection_id)?.and_then(|c| rule_for(&c));
    let Some(rule) = rule else {
        return Ok(());
    };
    let has_depot: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM accounts
                        WHERE connection_id = ?1 AND kind = 'brokerage' AND deleted_ms IS NULL)",
        [connection_id],
        |r| r.get(0),
    )?;
    if !has_depot {
        return Ok(());
    }
    let documents: Vec<(i64, i64, Option<String>)> = conn
        .prepare(
            "SELECT d.id, length(d.pdf_bytes), s.value
               FROM booking_documents d
               LEFT JOIN accounts a ON a.id = d.account_id
               LEFT JOIN settings s ON s.key = ?2 || d.id
              WHERE d.mime_type = 'application/pdf'
                AND (d.account_id IS NULL OR a.connection_id = ?1)",
        )?
        .query_map(params![connection_id, READ_KEY], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<Result<_, _>>()?;
    let mut pdf = conn.prepare("SELECT pdf_bytes FROM booking_documents WHERE id = ?1")?;
    for (id, size, stored) in documents {
        let stored = stored.and_then(|s| serde_json::from_str::<Read>(&s).ok());
        if stored
            .as_ref()
            .is_some_and(|r| r.version == READ_VERSION && r.size == size)
        {
            continue;
        }
        let bytes: Vec<u8> = pdf.query_row([id], |r| r.get(0))?;
        let read = Read {
            version: READ_VERSION,
            size,
            told: rule.read(&bytes),
            again: stored.map(|r| r.again).unwrap_or_default(),
        };
        save(conn, id, &read)?;
    }
    Ok(())
}

/// [`read_new`] for every login, after a merge: a document from another device comes without what
/// was read from it there.
pub(crate) fn read_merged(conn: &Connection) -> CoreResult<()> {
    let tx = conn.unchecked_transaction()?;
    let logins: Vec<i64> = tx
        .prepare("SELECT id FROM bank_connections WHERE deleted_ms IS NULL")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for login in logins {
        read_new(&tx, login)?;
    }
    tx.commit()?;
    Ok(())
}

fn save(conn: &Connection, document_id: i64, read: &Read) -> CoreResult<()> {
    conn.prepare_cached(
        "INSERT INTO settings(key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )?
    .execute(params![
        format!("{READ_KEY}{document_id}"),
        serde_json::to_string(read)?
    ])?;
    Ok(())
}

/// The user's "Dokumente neu einsortieren": every document of the login is read again, and what
/// was rejected is offered once more. Approved activities stay. Returns the number of drafts.
pub(crate) fn read_again(conn: &Connection, connection_id: i64) -> CoreResult<u32> {
    // a document at no account may belong to another bank: its decisions stay
    let Some(rule) = connector_of(conn, connection_id)?.and_then(|c| rule_for(&c)) else {
        return Ok(0);
    };
    let documents: Vec<(i64, String)> = conn
        .prepare(
            "SELECT d.id, s.value FROM booking_documents d
               JOIN settings s ON s.key = ?2 || d.id
               LEFT JOIN accounts a ON a.id = d.account_id
              WHERE d.account_id IS NULL OR a.connection_id = ?1",
        )?
        .query_map(params![connection_id, READ_KEY], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<Result<_, _>>()?;
    let mut ids = HashSet::new();
    for (id, value) in documents {
        if let Ok(mut read) = serde_json::from_str::<Read>(&value) {
            read.version = 0;
            save(conn, id, &read)?;
        }
        ids.insert(id);
    }
    read_new(conn, connection_id)?;
    for (id, mut read) in reads(conn)? {
        if ids.contains(&id) {
            read.again = read.told.statements.iter().map(|s| s.key(&rule)).collect();
            save(conn, id, &read)?;
        }
    }
    let depots: Vec<i64> = conn
        .prepare(
            "SELECT id FROM accounts
              WHERE connection_id = ?1 AND kind = 'brokerage' AND deleted_ms IS NULL",
        )?
        .query_map([connection_id], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut n = 0;
    for depot in depots {
        n += drafts(conn, depot)?.len() as u32;
    }
    Ok(n)
}

/// What the documents of `depot` say and the user has not decided on, newest first.
pub(crate) fn drafts(conn: &Connection, depot: i64) -> CoreResult<Vec<SecurityDraft>> {
    let own: Option<(i64, String, String)> = conn
        .query_row(
            "SELECT c.id, c.connector, a.account_number
               FROM accounts a JOIN bank_connections c ON c.id = a.connection_id
              WHERE a.id = ?1 AND a.kind = 'brokerage' AND a.deleted_ms IS NULL
                AND c.deleted_ms IS NULL",
            [depot],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((connection, connector, number)) = own else {
        return Ok(Vec::new());
    };
    let Some(rule) = rule_for(&connector) else {
        return Ok(Vec::new());
    };
    // a depot listed twice (two logins): nobody can say which one the document means
    let same_number = conn
        .prepare(
            "SELECT a.account_number FROM accounts a JOIN bank_connections c ON c.id = a.connection_id
              WHERE c.connector = ?1 AND a.kind = 'brokerage'
                AND a.deleted_ms IS NULL AND c.deleted_ms IS NULL",
        )?
        .query_map([&connector], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?
        .iter()
        .filter(|n| bare(n) == bare(&number))
        .count();
    if bare(&number).is_empty() || same_number != 1 {
        return Ok(Vec::new());
    }

    let mut decided: HashMap<String, bool> = HashMap::new();
    // what the bank lists itself, or another rule derived
    let (approved, mut listed): (Vec<_>, Vec<_>) = crate::security_transactions::list(conn, depot)?
        .into_iter()
        .partition(|t| t.external_id.starts_with(ID_PREFIX));
    let mut rows = conn.prepare(
        "SELECT external_id, deleted_ms IS NULL FROM security_transactions
          WHERE account_id = ?1 AND substr(external_id, 1, length(?2)) = ?2",
    )?;
    for row in rows.query_map(params![depot, ID_PREFIX], |r| Ok((r.get(0)?, r.get(1)?)))? {
        let (id, live) = row?;
        decided.insert(id, live);
    }

    let documents: Vec<(i64, String, String, Option<String>)> = conn
        .prepare(
            "SELECT d.id, d.title, s.value,
                    CASE WHEN a.kind = 'brokerage' AND a.id != ?3 THEN a.account_number END
               FROM booking_documents d
               JOIN settings s ON s.key = ?2 || d.id
               LEFT JOIN accounts a ON a.id = d.account_id
              WHERE d.account_id IS NULL OR a.connection_id = ?1
              ORDER BY d.id",
        )?
        .query_map(params![connection, READ_KEY, depot], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?
        .collect::<Result<_, _>>()?;
    let mut found: Vec<(i64, String, Statement)> = Vec::new();
    let mut cancelled: HashSet<String> = HashSet::new();
    // what the first document with a number says under it
    let mut first: HashMap<String, Vec<Statement>> = HashMap::new();
    // two documents with one number and different content: neither can be trusted
    let mut contradicted: HashSet<String> = HashSet::new();
    let mut of_document: HashMap<i64, HashSet<String>> = HashMap::new();
    for (id, title, value, filed_at) in documents {
        let Some(read) = serde_json::from_str::<Read>(&value).ok() else {
            continue;
        };
        // filed at another depot, it contradicts the number it names, unless it names that one too
        let misfiled = filed_at.is_some_and(|at| !read.told.depots().contains(&bare(&at)));
        let named = read.told.cancelled.into_iter();
        cancelled.extend(
            named
                .filter(|c| bare(&c.depot) == bare(&number))
                .map(|c| c.number),
        );
        let mut by_number: HashMap<String, Vec<Statement>> = HashMap::new();
        for statement in read.told.statements {
            if misfiled || bare(&statement.depot) != bare(&number) {
                continue;
            }
            let external_id = statement.external_id(&rule);
            let parts = by_number.entry(statement.number.clone()).or_default();
            parts.push(statement.clone());
            let open = match decided.get(&external_id) {
                Some(true) => false,
                Some(false) => read.again.contains(&statement.key(&rule)),
                None => true,
            };
            if open
                && !found
                    .iter()
                    .any(|(_, _, s)| s.external_id(&rule) == external_id)
            {
                found.push((id, title.clone(), statement));
            }
            of_document.entry(id).or_default().insert(external_id);
        }
        for (number, parts) in by_number {
            // a part approved from a document that said something else
            let other = approved.iter().any(|t| {
                is_part(&t.external_id, &number)
                    && !parts
                        .iter()
                        .any(|s| s.external_id(&rule) == t.external_id && s.says(t))
            });
            if other || first.get(&number).is_some_and(|f| *f != parts) {
                contradicted.insert(number.clone());
            }
            first.entry(number).or_insert(parts);
        }
    }
    found.retain(|(_, _, s)| !cancelled.contains(&s.number));
    let mut told = approved;
    told.extend(
        found
            .iter()
            .map(|(_, _, s)| s.transaction(s.external_id(&rule), None)),
    );
    found.retain(|(_, _, s)| !contradicted.contains(&s.number));

    let mut held = conn.prepare(
        "SELECT name FROM holdings WHERE account_id = ?1 AND isin = ?2 AND name != '' LIMIT 1",
    )?;
    let mut out = Vec::new();
    // Each listed activity stands for one statement: two equal savings plans on a day are two.
    for (document_id, document_title, statement) in found {
        let name = held
            .query_row(params![depot, statement.isin], |r| r.get(0))
            .optional()?;
        let transaction = statement.transaction(statement.external_id(&rule), name);
        if let Some(i) = listed.iter().position(|l| same_event(&transaction, l)) {
            listed.swap_remove(i);
            continue;
        }
        // told once more by another document, under another number: nobody can say which one counts
        let beside = &of_document[&document_id];
        if told
            .iter()
            .chain(&listed)
            .any(|t| !beside.contains(&t.external_id) && same_payment(&transaction, t))
        {
            continue;
        }
        out.push(SecurityDraft {
            document_id,
            document_title,
            transaction,
        });
    }
    out.sort_by(|a, b| {
        (&b.transaction.booking_date, b.document_id)
            .cmp(&(&a.transaction.booking_date, a.document_id))
    });
    Ok(out)
}

/// The same trade or payment, told by two sources: they may use the trade day or the value date,
/// state the amount before or after fees and taxes, and round the units or leave them out. So units
/// do not count: two purchases of one security for the same amount on one day are told apart by
/// their number only.
fn same_event(a: &SecurityTransaction, b: &SecurityTransaction) -> bool {
    a.isin == b.isin
        && a.direction == b.direction
        && (a.value_cents == b.value_cents
            || net_cents(a) == net_cents(b)
            || net_cents(a) == b.value_cents)
        && share_a_day(a, b)
}

/// Income of one security on one day, whatever the amounts: a security rarely pays twice on a day,
/// so the second statement may well correct the first. Purchases keep the number of their order.
fn same_payment(a: &SecurityTransaction, b: &SecurityTransaction) -> bool {
    a.direction == SecurityDirection::Dividend
        && a.direction == b.direction
        && a.isin == b.isin
        && share_a_day(a, b)
}

/// Whether a day of `a`, trade or value date, is one of `b`.
fn share_a_day(a: &SecurityTransaction, b: &SecurityTransaction) -> bool {
    let days = [&b.booking_date, &b.settlement_date];
    [&a.booking_date, &a.settlement_date]
        .iter()
        .any(|d| !d.is_empty() && days.contains(d))
}

/// What was paid or received in the end.
fn net_cents(t: &SecurityTransaction) -> i64 {
    let costs = t.fees_cents + t.taxes_cents;
    match t.direction {
        SecurityDirection::Buy => t.value_cents + costs + t.accrued_interest_cents,
        _ => t.value_cents - costs + t.accrued_interest_cents,
    }
}

/// Turns the drafts `external_ids` into activities of `depot` (`approve`), or puts them aside.
/// What is no draft (any more) is left out. Returns the `external_id`s of those it decided on.
pub(crate) fn decide(
    conn: &Connection,
    depot: i64,
    external_ids: &[String],
    approve: bool,
) -> CoreResult<Vec<String>> {
    let mut decided = Vec::new();
    let number = account_number(conn, depot)?;
    for draft in drafts(conn, depot)? {
        if !external_ids.contains(&draft.transaction.external_id) {
            continue;
        }
        upsert(conn, depot, &draft.transaction)?;
        if !approve {
            withdraw(conn, depot, &draft.transaction.external_id)?;
            forget_again(conn, &key(&number, &draft.transaction.external_id))?;
        }
        decided.push(draft.transaction.external_id);
    }
    if approve && !decided.is_empty() {
        link_cash_bookings(conn)?;
    }
    Ok(decided)
}

/// Takes back approvals of [`decide`]: the activities `external_ids` go, their cash bookings are
/// free again and the drafts open, as far as their documents are still stored. Returns how many
/// activities there were. Other devices see a rejection.
pub(crate) fn undo_approval(
    conn: &Connection,
    depot: i64,
    external_ids: &[String],
) -> CoreResult<u32> {
    let Some(rule) = connector_of_account(conn, depot)?.and_then(|(_, c)| rule_for(&c)) else {
        return Ok(0);
    };
    let mut undone = HashSet::new();
    for id in external_ids.iter().filter(|id| id.starts_with(ID_PREFIX)) {
        // a link left on the deleted row would keep the booking taken
        let live = conn.execute(
            "UPDATE security_transactions SET cash_transaction_id = NULL
              WHERE account_id = ?1 AND external_id = ?2 AND deleted_ms IS NULL",
            params![depot, id],
        )?;
        if live > 0 {
            withdraw(conn, depot, id)?;
            undone.insert(id.as_str());
        }
    }
    let number = account_number(conn, depot)?;
    for (document, mut read) in reads(conn)? {
        let told: Vec<String> = (read.told.statements.iter())
            .filter(|s| bare(&s.depot) == bare(&number))
            .filter(|s| undone.contains(s.external_id(&rule).as_str()))
            .map(|s| s.key(&rule))
            .collect();
        if !told.is_empty() {
            read.again.extend(told);
            save(conn, document, &read)?;
        }
    }
    Ok(undone.len() as u32)
}

/// Stores a PDF the user picked at `depot` and reads it at once. It is filed at the depot of the
/// login it names, at `depot` when it names none of them or several.
pub(crate) fn import(
    conn: &Connection,
    depot: i64,
    file_name: &str,
    pdf: &[u8],
) -> CoreResult<StatementImport> {
    let login = connector_of_account(conn, depot)?;
    let Some((login, rule)) = login.and_then(|(id, c)| Some((id, rule_for(&c)?))) else {
        return Err(CoreError::invalid(tr(
            "Für dieses Depot liest GiroCrab keine Belege.",
        )));
    };
    if !pdf.starts_with(b"%PDF") {
        return Err(CoreError::invalid(tr("Die Datei ist kein PDF.")));
    }
    let told = rule.read(pdf);
    let depots: Vec<(i64, String)> = conn
        .prepare(
            "SELECT id, account_number FROM accounts
              WHERE connection_id = ?1 AND kind = 'brokerage' AND deleted_ms IS NULL",
        )?
        .query_map([login], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let depot_of = |name: &str| {
        let mut all = depots.iter().filter(|(_, n)| bare(n) == bare(name));
        all.next()
            .filter(|_| all.next().is_none())
            .map(|(id, _)| *id)
    };
    let named: Vec<i64> = told.depots().into_iter().filter_map(depot_of).collect();
    let named_depot = match told.depots()[..] {
        [name] => depot_of(name),
        _ => None,
    };
    let at = named_depot.unwrap_or(depot);
    let external_ids: Vec<String> = (told.statements.iter())
        .map(|s| s.external_id(&rule))
        .collect();
    // how many of its drafts are open at `depot` and at the others it names
    let offered = || -> CoreResult<(usize, usize)> {
        let (mut here, mut elsewhere) = (0, 0);
        for &id in &named {
            let mut all = drafts(conn, id)?;
            all.retain(|d| external_ids.contains(&d.transaction.external_id));
            if id == depot {
                here += all.len();
            } else {
                elsewhere += all.len();
            }
        }
        Ok((here, elsewhere))
    };
    let before = offered()?;
    let result = |otherwise| -> CoreResult<StatementImport> {
        let after = offered()?;
        Ok(if after.0 > before.0 {
            StatementImport::Draft
        } else if after.1 > before.1 {
            StatementImport::OtherDepot
        } else {
            otherwise
        })
    };
    if let Some(document) = crate::documents::same_file(conn, pdf)? {
        // filed at another depot than it names, it would never be offered
        if let Some(named) = named_depot
            && filed_at_another_depot(conn, document, named)?
        {
            crate::documents::move_to_account(conn, document, Some(named))?;
        }
        // added elsewhere in the app, maybe not read yet
        read_new(conn, login)?;
        return result(StatementImport::AlreadyStored);
    }
    let today = crate::dates::today_iso();
    let document = crate::documents::insert_doc(
        conn,
        None,
        Some(at),
        &crate::documents::title_from_file(file_name),
        "beleg",
        "application/pdf",
        file_name,
        pdf,
        "",
        (told.statements.first()).map_or(&today, |s| &s.booking_date),
    )?;
    let Some(document) = document else {
        return Ok(StatementImport::AlreadyStored);
    };
    // added by hand: the user knows it
    crate::documents::mark_seen(conn, &[document], true)?;
    // Rejected earlier and its document deleted since: adding it asks once more. A copy of a
    // document that is still there changes nothing.
    let stored = reads(conn)?;
    let others = stored.iter().flat_map(|(_, r)| &r.told.statements);
    let mut again = Vec::new();
    for s in &told.statements {
        let rejected: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM security_transactions
                            WHERE account_id = ?1 AND external_id = ?2 AND deleted_ms IS NOT NULL)",
            params![depot_of(&s.depot), s.external_id(&rule)],
            |r| r.get(0),
        )?;
        if rejected && !others.clone().any(|o| o.is_about(&s.depot, &s.number)) {
            again.push(s.key(&rule));
        }
    }
    let read = Read {
        version: READ_VERSION,
        size: pdf.len() as i64,
        told,
        again,
    };
    save(conn, document, &read)?;
    result(StatementImport::NoDraft)
}

fn filed_at_another_depot(conn: &Connection, document: i64, depot: i64) -> CoreResult<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM booking_documents d JOIN accounts a ON a.id = d.account_id
                        WHERE d.id = ?1 AND a.kind = 'brokerage' AND a.id != ?2)",
        [document, depot],
        |r| r.get(0),
    )?)
}

/// The stored document each approved activity of `depot` was read from, by the activity's id.
/// Without an entry the document is gone, or the activity never had one: another document with the
/// same number that says something else is not its source.
pub(crate) fn sources(conn: &Connection, depot: i64) -> CoreResult<HashMap<i64, i64>> {
    let mut out = HashMap::new();
    let mut activities = crate::security_transactions::list(conn, depot)?;
    activities.retain(|t| t.external_id.starts_with(ID_PREFIX));
    if activities.is_empty() {
        return Ok(out);
    }
    let Some(rule) = connector_of_account(conn, depot)?.and_then(|(_, c)| rule_for(&c)) else {
        return Ok(out);
    };
    let number = account_number(conn, depot)?;
    let mut stored = reads(conn)?;
    stored.sort_by_key(|(id, _)| *id);
    // several documents may carry one number
    let mut told: HashMap<String, Vec<(i64, Statement)>> = HashMap::new();
    for (id, read) in stored {
        // another depot may use the same number for a statement
        for s in read.told.statements {
            if bare(&s.depot) == bare(&number) {
                told.entry(s.external_id(&rule)).or_default().push((id, s));
            }
        }
    }
    for activity in activities {
        let found = told.get(&activity.external_id);
        let source = found.and_then(|all| all.iter().find(|(_, s)| s.says(&activity)));
        if let Some((document, _)) = source {
            out.insert(activity.id, *document);
        }
    }
    Ok(out)
}

/// The login of a depot and its connector.
fn connector_of_account(conn: &Connection, depot: i64) -> CoreResult<Option<(i64, String)>> {
    Ok(conn
        .query_row(
            "SELECT c.id, c.connector FROM accounts a JOIN bank_connections c ON c.id = a.connection_id
              WHERE a.id = ?1 AND a.kind = 'brokerage' AND a.deleted_ms IS NULL AND c.deleted_ms IS NULL",
            [depot],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

fn account_number(conn: &Connection, depot: i64) -> CoreResult<String> {
    Ok(conn.query_row(
        "SELECT account_number FROM accounts WHERE id = ?1",
        [depot],
        |r| r.get(0),
    )?)
}

/// What was read from every stored document.
fn reads(conn: &Connection) -> CoreResult<Vec<(i64, Read)>> {
    let stored: Vec<(String, String)> = conn
        .prepare("SELECT key, value FROM settings WHERE substr(key, 1, length(?1)) = ?1")?
        .query_map([READ_KEY], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    Ok(stored
        .iter()
        .filter_map(|(key, value)| {
            let id = key[READ_KEY.len()..].parse().ok()?;
            Some((id, serde_json::from_str(value).ok()?))
        })
        .collect())
}

/// Ends the second offer of [`read_again`] for one draft, also in a copy of its document.
fn forget_again(conn: &Connection, key: &str) -> CoreResult<()> {
    for (id, mut read) in reads(conn)? {
        if read.again.iter().any(|k| k == key) {
            read.again.retain(|k| k != key);
            save(conn, id, &read)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
