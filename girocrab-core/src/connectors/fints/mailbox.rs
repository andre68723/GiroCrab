//! Bank mailbox ("Postfach") over FinTS: HKPOF lists the documents of the whole login,
//! HKKAA fetches one of them. The only FinTS way to depot documents, and at the DKB also to
//! statements fetched before (its HKEKP takes no statement number). Field meanings: FinTS 3.0
//! Messages 2022, C.9.10 "Postfach". Nothing is acknowledged here (no HKQTG).

use std::sync::LazyLock;

use regex::Regex;

use super::accounts::account_label;
use super::dialog::{SCA_NOT_ASKED, tan_demanded};
use super::statements::segment_layout;
use super::syntax::{Segment, SegmentBuilder, Value};
use super::{BankReply, FinTsConnector, FinTsState, SepaAccount, UpdAccount, fints_date};
use crate::connectors::{ConnectContext, FetchResult};
use crate::depot_debug::log;
use crate::documents::{RemoteDocument, account_document_type};
use crate::error::{CoreError, CoreResult};
use crate::i18n::{tr, trf};

/// `source_url` prefix of mailbox documents, followed by `<account>:<document id>`.
pub(crate) const SOURCE_PREFIX: &str = "fints:hkkaa:";
/// The one bank whose HKEKP statements come from the mailbox instead.
pub(crate) const DKB_BLZ: &str = "12030000";
/// Documents per fetch the user started; the rest waits for the next one.
pub(super) const MAX_PER_FETCH: usize = 50;
/// The weekly fetch only takes recent documents, and few of them.
pub(super) const MAX_PER_AUTO_FETCH: usize = 10;
const AUTO_DAYS: i64 = 90;
const MAX_LIST_PAGES: usize = 20;
/// PDF bytes one fetch holds until they are stored; the rest waits for the next one.
pub(super) const MAX_HELD_BYTES: usize = 60 * 1024 * 1024;
/// Documents refused in a row after which the fetch stops asking.
const MAX_REFUSED: usize = 3;

/// One document of the mailbox list (HIPOF).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Entry {
    id: String,
    subject: String,
    /// `YYYY-MM-DD` the bank provided it on, "" = unknown.
    provided: String,
    /// Kontoverbindung (KTI): IBAN, number, sub-account, bank code; "" = not given.
    iban: String,
    number: String,
    sub: String,
    blz: String,
    /// Format codes the bank names (4 = PDF); empty = not said.
    formats: Vec<String>,
}

/// The mailbox list, read once per fetch.
#[derive(Debug, Clone, Default)]
pub(super) struct Listing {
    entries: Vec<Entry>,
    /// Entries without a document id, or pages left unread.
    incomplete: bool,
}

/// What a mailbox fetch brought for one account.
#[derive(Debug, Default)]
pub(super) struct MailboxDocuments {
    pub(super) documents: Vec<RemoteDocument>,
    pub(super) warnings: Vec<String>,
    pub(super) hints: Vec<String>,
    pub(super) incomplete: bool,
    /// No further mailbox order in this fetch: dialog lost, a TAN wanted, or [`MAX_HELD_BYTES`].
    stopped: bool,
}

/// Reads one HIPOF segment (v1 has no mailbox id and document status before the formats).
pub(super) fn parse_entry(s: &Segment) -> Option<Entry> {
    let id = s.get(1, 0);
    if id.is_empty() {
        return None;
    }
    // one group per format, up to nine
    let formats = s
        .elements
        .iter()
        .skip(if s.version() >= 2 { 14 } else { 12 });
    let formats = formats.filter_map(|el| Some(el.first()?.text().to_string()));
    Some(Entry {
        id: id.to_string(),
        subject: s.get(3, 0).to_string(),
        provided: fints_date(s.get(4, 0)).unwrap_or_default(),
        iban: s.get(10, 0).replace(' ', "").to_uppercase(),
        number: s.get(10, 2).to_string(),
        sub: s.get(10, 3).to_string(),
        blz: s.get(10, 5).to_string(),
        formats: formats.filter(|f| !f.is_empty()).collect(),
    })
}

fn bare(s: &str) -> &str {
    s.trim_start_matches('0')
}

/// Whether `entry` names this account: by the IBAN if it has one, else by number, bank code
/// and sub-account (depots have no IBAN). A missing part is no wildcard; leading zeros do not
/// count, so sub-account "00" is none.
fn names(entry: &Entry, acc: &SepaAccount) -> bool {
    if !entry.iban.is_empty() {
        return entry.iban == acc.iban;
    }
    !bare(&entry.number).is_empty()
        && bare(&entry.number) == bare(&acc.account_number)
        && !entry.blz.is_empty()
        && entry.blz == acc.blz
        && bare(&entry.sub) == bare(&acc.sub_account)
}

/// The one account of the login `entry` belongs to; `None` when it names none or several, or
/// when another account shares the key it is stored under.
pub(super) fn owner(
    entry: &Entry,
    accounts: &[(SepaAccount, Option<UpdAccount>)],
) -> Option<String> {
    let mut found = accounts.iter().filter(|(a, _)| names(entry, a));
    let label = account_label(&found.next()?.0);
    let same_key = accounts.iter().filter(|(a, _)| account_label(a) == label);
    (found.next().is_none() && same_key.count() == 1).then_some(label)
}

/// Why an entry has no account, in the order of the log line.
const REASONS: [&str; 10] = [
    "iban_unknown",
    "number_missing",
    "number_unknown",
    "blz_missing",
    "blz_other",
    "sub_only_entry",
    "sub_only_account",
    "sub_other",
    "several",
    "shared_key",
];

/// Title from the bank's subject, without the account it was sent for.
pub(super) fn title(subject: &str, acc: &SepaAccount) -> String {
    static ACCOUNT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)\s+zu[mr]?\s+(?:Konto|Depot|Kreditkarte|Karte)\s+(?:[A-Z]{2}\d{2}|[\dX*]{4})[\dX*]*(?:\s[\dX*]{2,})*",
        )
        .expect("valid regex")
    });
    let mut text = ACCOUNT.replace_all(subject, "").to_string();
    for own in [&acc.iban, &acc.account_number] {
        if own.len() >= 5 {
            text = text.replace(own.as_str(), "");
        }
    }
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        tr("Dokument aus dem Postfach").into()
    } else {
        text
    }
}

/// The day a subject names ("vom 21.12.2026"), `YYYY-MM-DD`.
fn subject_date(subject: &str) -> Option<String> {
    static DATE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\bvom (\d{2})\.(\d{2})\.(\d{4})\b").expect("valid regex"));
    let c = DATE.captures(subject)?;
    fints_date(&format!("{}{}{}", &c[3], &c[2], &c[1]))
}

/// The weekly fetch leaves a job out because of its TAN.
fn sca_not_asked() -> CoreError {
    CoreError::Bank {
        code: SCA_NOT_ASKED.into(),
        message: String::new(),
    }
}

/// Return code of an error for the log, never the bank's wording.
pub(super) fn error_code(e: &CoreError) -> &str {
    match e {
        CoreError::Bank { code, .. }
            if code == SCA_NOT_ASKED
                || (code.len() == 4 && code.bytes().all(|b| b.is_ascii_digit())) =>
        {
            code
        }
        CoreError::Network { .. } => "network",
        CoreError::SessionClosed => "cancelled",
        _ => "other",
    }
}

/// The bank refused this one order and the dialog goes on. The first code is often the
/// general 9050, so all of them count: 9800 ends the dialog, 99xx is about PIN and TAN.
fn refused_only(e: &CoreError) -> bool {
    match e {
        CoreError::Bank { code, message } => {
            code.starts_with('9')
                && !message
                    .split(" / ")
                    .any(|m| m.starts_with("9800") || m.starts_with("99"))
        }
        CoreError::Protocol { .. } => true,
        _ => false,
    }
}

/// Whether the account already has this PDF: the mailbox and HKEKP deliver the same statements.
/// One from HKEKP is compared only with documents of the mailbox, so nothing changes elsewhere.
pub(crate) fn stored_already(
    db: &rusqlite::Connection,
    account: i64,
    source: &str,
    bytes: &[u8],
) -> CoreResult<bool> {
    let mailbox = source.starts_with(SOURCE_PREFIX);
    if !mailbox && !source.starts_with("fints:hkekp:") {
        return Ok(false);
    }
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM booking_documents WHERE content_sha256 = ?2
           AND account_id = ?1 AND (?3 OR source_url LIKE 'fints:hkkaa:%'))",
        rusqlite::params![
            account,
            crate::documents::sync::content_sha256(bytes),
            mailbox
        ],
        |r| r.get(0),
    )?)
}

/// Lets a deleted mailbox document be fetched again.
pub(crate) fn forget(db: &rusqlite::Connection, sources: &[String]) -> CoreResult<()> {
    let logins: Vec<(i64, crate::secret::SecretJson)> = db
        .prepare(
            "SELECT id, state_json FROM bank_connections
              WHERE connector LIKE 'fints:%' AND deleted_ms IS NULL",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (id, state) in logins {
        let Ok(mut st) = state.decode::<FinTsState>() else {
            continue;
        };
        let before = st.mailbox_known.len();
        st.mailbox_known.retain(|k| !sources.contains(k));
        if st.mailbox_known.len() != before {
            let state = crate::secret::SecretJson::encode(&st)?;
            crate::vault::connections::store_state(db, id, &state)?;
        }
    }
    Ok(())
}

impl FinTsConnector {
    /// Whether documents of this account come from the mailbox: bank and account must name both
    /// orders. A working HKEKA/HKEKP or Sparkasse e-Postfach stays in use, except at the DKB.
    pub(super) fn uses_mailbox(&self, upd: Option<&UpdAccount>) -> bool {
        let offered = ["HKPOF", "HKKAA"]
            .iter()
            .all(|tx| self.bank_supports(tx) && upd.is_some_and(|u| u.allowed.contains(*tx)));
        let statements = self
            .statement_tx()
            .is_some_and(|tx| upd.is_none_or(|u| u.allows(tx)));
        let uses = offered
            && self.sparkasse_postfach_host().is_none()
            && (!statements || self.blz == DKB_BLZ);
        log(&format!(
            "mailbox: blz={} HKPOF={:?} HKKAA={:?} tan={:?}/{:?} offered={offered} statements={statements} using={uses}",
            self.blz,
            self.st.versions.get("HKPOF"),
            self.st.versions.get("HKKAA"),
            self.st.tan_required.get("HKPOF"),
            self.st.tan_required.get("HKKAA"),
        ));
        uses
    }

    /// The account a document belongs to, else the reason for the log (one of [`REASONS`]):
    /// [`owner`], or the depot whose sub-account the entry leaves out. The DKB does so, though
    /// its user parameters give one.
    fn document_owner(
        &self,
        entry: &Entry,
        accounts: &[(SepaAccount, Option<UpdAccount>)],
    ) -> Result<String, &'static str> {
        let same_number = |number: &str| bare(number) == bare(&entry.number);
        let same_sub = |sub: &str| bare(sub) == bare(&entry.sub);
        let same_blz = |u: &UpdAccount| {
            let blz = if u.blz.is_empty() { &self.blz } else { &u.blz };
            *blz == entry.blz
        };
        let same = |u: &&UpdAccount| same_number(&u.account_number) && same_blz(u);
        let mut replaced = self.upd_replaced.iter().filter(same);
        let by_number = entry.iban.is_empty();
        match owner(entry, accounts) {
            Some(_) if by_number && replaced.any(|u| same_sub(&u.sub_account)) => {
                return Err("several");
            }
            Some(label) => return Ok(label),
            None => {}
        }
        match accounts.iter().filter(|(a, _)| names(entry, a)).count() {
            0 if !by_number => return Err("iban_unknown"),
            0 if bare(&entry.number).is_empty() => return Err("number_missing"),
            0 => {}
            1 => return Err("shared_key"),
            _ => return Err("several"),
        }
        let mut fits: Vec<_> = accounts.iter().collect();
        fits.retain(|(a, _)| same_number(&a.account_number));
        if fits.is_empty() {
            return Err("number_unknown");
        } else if entry.blz.is_empty() {
            return Err("blz_missing");
        }
        fits.retain(|(a, _)| a.blz == entry.blz);
        let Some((acc, upd)) = fits.first() else {
            return Err("blz_other");
        };
        if !bare(&entry.sub).is_empty() {
            let none = fits.iter().all(|(a, _)| bare(&a.sub_account).is_empty());
            return Err(if none { "sub_only_entry" } else { "sub_other" });
        }
        // also accounts that are not fetched, which only the user parameters list
        let listed = self.upd.iter().chain(&self.upd_replaced).filter(same);
        if fits.len() > 1 || listed.count() > 1 {
            return Err("several");
        }
        let depot = acc.iban.is_empty() && upd.as_ref().is_some_and(UpdAccount::is_depot);
        if !depot || entry.blz != DKB_BLZ {
            return Err("sub_only_account");
        }
        let label = account_label(acc);
        let same_key = accounts.iter().filter(|(a, _)| account_label(a) == label);
        if same_key.count() == 1 {
            Ok(label)
        } else {
            Err("shared_key")
        }
    }

    /// Whether the bank wanted a TAN or an approval for a mailbox order the last time.
    fn mailbox_wants_sca(&self) -> bool {
        ["HKPOF", "HKKAA"]
            .iter()
            .any(|tx| self.st.sca_seen.contains(*tx))
    }

    /// Sends a mailbox order. The weekly fetch (`auto`) neither asks for a TAN nor waits for an
    /// approval: it stops at the demand. With an app method the bank may have sent its push by
    /// then, as the demand only comes with the reply to HKTAN; `sca_seen` keeps it from recurring.
    async fn mailbox_request(
        &mut self,
        ctx: &ConnectContext,
        tx: &str,
        segment: Vec<u8>,
        auto: bool,
    ) -> CoreResult<BankReply> {
        if !auto {
            return self.request(ctx, tx, segment).await;
        }
        if ctx.cancelled.is_set() {
            return Err(CoreError::SessionClosed);
        }
        let sec = self.sec();
        let mut payload = vec![segment];
        if sec != "999" && self.needs_hktan(tx) {
            payload.push(self.hktan_process4(4, tx));
        }
        let reply = self.send(ctx, payload, &sec, None).await?;
        if self.learn_sca(tx, &reply) {
            return Err(sca_not_asked());
        }
        reply.check()?;
        Ok(reply)
    }

    /// The mailbox list of the whole login (HKPOF), all pages.
    async fn mailbox_listing(&mut self, ctx: &ConnectContext, auto: bool) -> CoreResult<Listing> {
        if let Some(l) = &self.mailbox {
            return Ok(l.clone());
        }
        let v = self.version("HKPOF");
        let mut out = Listing::default();
        let mut touchdown: Option<String> = None;
        let (mut pages, mut unreadable) = (0, 0);
        loop {
            // no filter: which ones a bank takes differs, and all of them are optional
            let mut b = SegmentBuilder::new("HKPOF", 3, v);
            if let Some(t) = &touchdown {
                for _ in 0..if v >= 2 { 6 } else { 2 } {
                    b = b.raw("");
                }
                b = b.de(&[t]);
            }
            let r = self.mailbox_request(ctx, "HKPOF", b.build(), auto).await?;
            pages += 1;
            for s in r.all("HIPOF") {
                if out.entries.is_empty() && unreadable == 0 {
                    log(&format!(
                        "mailbox: HIPOF v{} layout: {}",
                        s.version(),
                        segment_layout(s)
                    ));
                }
                match parse_entry(s) {
                    Some(e) => out.entries.push(e),
                    None => unreadable += 1,
                }
            }
            touchdown = r.code("3040").and_then(|c| c.3.first().cloned());
            if touchdown.is_none() || pages == MAX_LIST_PAGES {
                break;
            }
        }
        out.incomplete = unreadable > 0 || touchdown.is_some();
        log(&format!(
            "mailbox: HKPOF v{v} pages={pages} entries={} unreadable={unreadable} cut={}",
            out.entries.len(),
            touchdown.is_some()
        ));
        self.mailbox = Some(out.clone());
        Ok(out)
    }

    /// The PDF in a HIKAA reply to the request for document `id`.
    fn mailbox_pdf(reply: &BankReply, id: &str) -> Option<Vec<u8>> {
        reply.all("HIKAA").find_map(|s| {
            let same = s.get(1, 0) == id;
            let pdf = s.elements.iter().flatten().find_map(|v| match v {
                Value::Binary(b) if b.starts_with(b"%PDF") => Some(b.clone()),
                _ => None,
            });
            log(&format!(
                "mailbox: HIKAA v{} id_match={same} pdf={} layout: {}",
                s.version(),
                pdf.is_some(),
                segment_layout(s)
            ));
            pdf.filter(|_| same)
        })
    }

    /// The weekly mailbox documents of the accounts `due`, after all bookings are read: an error
    /// here costs no bookings. Once the bank wants a TAN, all of them wait for the next week.
    pub(super) async fn weekly_mailbox(
        &mut self,
        ctx: &ConnectContext,
        accounts: &[(SepaAccount, Option<UpdAccount>)],
        due: &[String],
        result: &mut FetchResult,
    ) {
        let mut stopped = false;
        for label in due {
            if !stopped && !self.mailbox_wants_sca() {
                match self.mailbox_documents(ctx, accounts, label, true).await {
                    Ok(m) => {
                        result.documents.extend(m.documents);
                        result.documents_incomplete |= m.incomplete;
                        result.statements_fetched.push(label.clone());
                        stopped = m.stopped;
                        continue;
                    }
                    Err(e) => {
                        let code = error_code(&e);
                        // a refused document says nothing about the next account, a refused list does
                        stopped = self.mailbox.is_none() || !refused_only(&e);
                        log(&format!(
                            "mailbox: auto fetch code={code} stopped={stopped}"
                        ));
                    }
                }
            }
            if self.mailbox_wants_sca() {
                result.statements_fetched.push(label.clone());
            }
        }
    }

    /// The statements of HKEKP/HKEKA instead, when the mailbox has no list or nothing for the
    /// account; `None` where that way does not exist. Only for a fetch the user started: it may
    /// ask for a TAN, knows no limit and acknowledges earlier statements (HKQTG).
    async fn statements_instead(
        &mut self,
        ctx: &ConnectContext,
        (acc, upd): &(SepaAccount, Option<UpdAccount>),
        wanted: &str,
    ) -> Option<CoreResult<Vec<RemoteDocument>>> {
        let tx = self.statement_tx()?;
        if !upd.as_ref()?.allows(tx) {
            return None;
        }
        log(&format!("mailbox: using {tx} instead"));
        Some(self.statements_pdf(ctx, acc, wanted).await)
    }

    /// New documents of the account `wanted`, newest first and at most [`MAX_PER_FETCH`]. What
    /// was loaded before an error is kept; the rest follows with the next fetch. `auto`: the
    /// weekly fetch, see [`MAX_PER_AUTO_FETCH`].
    pub(super) async fn mailbox_documents(
        &mut self,
        ctx: &ConnectContext,
        accounts: &[(SepaAccount, Option<UpdAccount>)],
        wanted: &str,
        auto: bool,
    ) -> CoreResult<MailboxDocuments> {
        // its documents would be dropped on storing, but remembered as fetched
        if ctx.skipped_accounts.contains(wanted) {
            return Err(CoreError::invalid(tr(
                "Dieses Konto ist archiviert oder vom Abruf ausgenommen.",
            )));
        }
        let Some(account) = accounts.iter().find(|(a, _)| account_label(a) == wanted) else {
            return Err(CoreError::NotFound {
                what: trf("Konto {0}", &[&wanted]),
            });
        };
        let acc = &account.0;
        let mut out = MailboxDocuments::default();
        let listing = match self.mailbox_listing(ctx, auto).await {
            Ok(l) => l,
            Err(e) => {
                log(&format!("mailbox: HKPOF failed code={}", error_code(&e)));
                if auto || !refused_only(&e) {
                    return Err(e);
                }
                let Some(statements) = self.statements_instead(ctx, account, wanted).await else {
                    return Err(e);
                };
                out.documents = statements?;
                out.warnings.push(trf(
                    "Das Postfach der Bank ließ sich nicht abrufen, nur neue Kontoauszüge wurden abgefragt ({0}).",
                    &[&e],
                ));
                out.incomplete = true;
                return Ok(out);
            }
        };
        let (mut own, mut others, mut unassigned, mut near) = (Vec::new(), 0, 0, 0);
        let mut reasons = [0; REASONS.len()];
        for e in &listing.entries {
            match self.document_owner(e, accounts) {
                Ok(l) if l == wanted => own.push(e),
                Ok(_) => others += 1,
                Err(reason) => {
                    unassigned += 1;
                    for (name, count) in REASONS.iter().zip(&mut reasons) {
                        *count += usize::from(*name == reason);
                    }
                    near += usize::from(!e.number.is_empty() && e.number == acc.account_number);
                }
            }
        }
        // with the bank code: a depot number alone may exist at two banks
        let source = |e: &Entry| format!("{SOURCE_PREFIX}{}:{wanted}:{}", acc.blz, e.id);
        let is_pdf = |e: &Entry| e.formats.is_empty() || e.formats.iter().any(|f| f == "4");
        let total = own.len();
        let not_pdf = own.iter().filter(|e| !is_pdf(e)).count();
        own.retain(|e| is_pdf(e) && !self.st.mailbox_known.contains(&source(e)));
        let known = total - not_pdf - own.len();
        own.sort_by(|a, b| b.provided.cmp(&a.provided));
        // refused before: behind the others, the one tried longest ago first
        own.sort_by_key(|e| self.st.mailbox_refused.iter().position(|r| *r == source(e)));
        if auto {
            let today = crate::dates::today();
            own.retain(|e| {
                crate::dates::parse_iso(&e.provided)
                    .is_some_and(|d| crate::dates::days_between(d, today) <= AUTO_DAYS)
            });
        }
        let limit = if auto {
            MAX_PER_AUTO_FETCH
        } else {
            MAX_PER_FETCH
        };
        log(&format!(
            "mailbox: auto={auto} depot={} own={total} known={known} not_pdf={not_pdf} new={} limit={limit} other_accounts={others} unassigned={unassigned} same_number_unassigned={near}",
            acc.iban.is_empty(),
            own.len(),
        ));
        // counts and yes/no only: never a number, IBAN, subject or document id
        let reasons = REASONS.iter().zip(reasons);
        log(&format!(
            "mailbox: unassigned:{} account: has_iban={} has_sub={}",
            reasons
                .map(|(r, n)| format!(" {r}={n}"))
                .collect::<String>(),
            !acc.iban.is_empty(),
            !bare(&acc.sub_account).is_empty(),
        ));

        let (mut failed, mut in_a_row) = (0, 0);
        let mut error: Option<CoreError> = None;
        for (n, e) in own.iter().take(limit).enumerate() {
            if self.mailbox_bytes >= MAX_HELD_BYTES {
                log("mailbox: size limit reached");
                out.stopped = true;
                break;
            }
            let v = self.version("HKKAA");
            let seg = SegmentBuilder::new("HKKAA", 3, v).de(&[&e.id]).build();
            let got = match self.mailbox_request(ctx, "HKKAA", seg, auto).await {
                Ok(r) => Self::mailbox_pdf(&r, &e.id).ok_or_else(|| {
                    CoreError::protocol(tr("Die Antwort der Bank enthielt kein PDF."))
                }),
                Err(CoreError::SessionClosed) => return Err(CoreError::SessionClosed),
                Err(err) => Err(err),
            };
            self.st.mailbox_refused.retain(|r| *r != source(e));
            match got {
                Ok(bytes) => {
                    in_a_row = 0;
                    // no approval needed: the weekly fetch may try again (one for the login,
                    // unlike in `learn_sca`, does not count against it)
                    for tx in ["HKPOF", "HKKAA"] {
                        if !auto && !self.sca_asked.contains(tx) {
                            self.sca_seen_changed |= self.st.sca_seen.remove(tx);
                        }
                    }
                    self.mailbox_bytes += bytes.len();
                    let title = title(&e.subject, acc);
                    self.st.mailbox_known.push(source(e));
                    out.documents.push(RemoteDocument {
                        account_ref: wanted.to_string(),
                        booking_external_id: None,
                        doc_type: account_document_type(&title).into(),
                        mime_type: "application/pdf".into(),
                        file_name: format!("{}.pdf", title.replace(['/', '\\', ':'], "-")),
                        title,
                        source_url: source(e),
                        bytes,
                        date: subject_date(&e.subject).unwrap_or_else(|| e.provided.clone()),
                        delivered: e.provided.clone(),
                    });
                }
                Err(err) => {
                    failed += 1;
                    in_a_row += 1;
                    let code = error_code(&err);
                    log(&format!("mailbox: HKKAA #{} failed code={code}", n + 1));
                    // The next document may work after a refusal of this one, not after a lost
                    // connection, an ended dialog, or a TAN that was skipped or wrong.
                    let only_this = refused_only(&err) && !self.sca_asked.contains("HKKAA");
                    // also after a lost connection: an answer over the size limit looks the same
                    if !tan_demanded(&err) {
                        self.st.mailbox_refused.push(source(e));
                    }
                    error.get_or_insert(err);
                    if !only_this || in_a_row == MAX_REFUSED {
                        out.stopped = true;
                        break;
                    }
                }
            }
        }
        let open = own.len() - out.documents.len();
        log(&format!(
            "mailbox: HKKAA loaded={} failed={failed} open={open}",
            out.documents.len()
        ));
        if let Some(err) = error {
            // nothing came: the failure itself, never "no new documents"
            if out.documents.is_empty() {
                return Err(err);
            }
            out.warnings.push(trf(
                "Wegen eines Fehlers nicht geladene Dokumente: {0} ({1})",
                &[&failed, &err],
            ));
        }
        if open > 0 {
            out.warnings.push(trf(
                "Im Postfach der Bank liegen noch weitere Dokumente dieses Kontos: {0}. Ein weiterer Abruf lädt die nächsten, neueste zuerst.",
                &[&open],
            ));
        }
        if total == 0
            && !auto
            && let Some(statements) = self.statements_instead(ctx, account, wanted).await
        {
            out.documents = statements?;
            if !out.documents.is_empty() {
                out.incomplete = listing.incomplete;
                return Ok(out);
            }
        }
        if listing.incomplete {
            out.warnings
                .push(tr("Die Dokumentenliste der Bank ließ sich nicht vollständig lesen.").into());
        }
        out.incomplete = failed > 0 || listing.incomplete;
        if !out.documents.is_empty() {
            out.hints.push(trf(
                "Aus dem Postfach der Bank geladene Dokumente: {0}. Schon vorhandene werden nicht doppelt abgelegt.",
                &[&out.documents.len()],
            ));
        } else if total == 0 {
            out.hints
                .push(tr("Im Postfach der Bank liegt kein Dokument zu diesem Konto.").into());
            if unassigned > 0 {
                out.hints.push(trf(
                    "Dokumente ohne erkennbares Konto, nicht geladen: {0}",
                    &[&unassigned],
                ));
            }
        } else if known > 0 {
            out.hints.push(trf(
                "Keine neuen Dokumente im Postfach der Bank; bereits früher geladen: {0}",
                &[&known],
            ));
        }
        if not_pdf > 0 {
            out.hints.push(trf(
                "Nicht als PDF verfügbare Dokumente, nicht geladen: {0}",
                &[&not_pdf],
            ));
        }
        Ok(out)
    }
}
