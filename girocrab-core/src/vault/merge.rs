//! Merging another vault file (iCloud peer snapshot or a second vault) into this one.

use std::collections::HashMap;

use rusqlite::{Connection, params};
use zeroize::Zeroizing;

use super::Vault;
use crate::app_log::{AppLogEvent, record_beside};
use crate::error::{CoreError, CoreResult};
use crate::secret::raw_key_sql;

impl Vault {
    // includes soft-deleted rows: the merge reads and matches every row of
    // both vaults, deleted ones too
    /// `legacy`: the other vault was written by a v7 build (no uuids).
    /// Returns also how many stored documents were added or changed.
    fn merge_attached(conn: &Connection, legacy: bool) -> CoreResult<(MergeStats, u32)> {
        let mut st = MergeStats::default();
        let tx = conn.unchecked_transaction()?;

        // Built-in groups match by immutable role; custom groups by literal name.
        let mut group_map: HashMap<i64, i64> = HashMap::new();
        {
            let rows: Vec<(i64, String, String, i64, Option<String>)> = tx
                .prepare("SELECT id, name, sf_symbol, sort_order, builtin_role FROM other.account_groups")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
                .collect::<Result<_, _>>()?;
            for (oid, name, sym, ord, role) in rows {
                tx.execute(
                    "INSERT OR IGNORE INTO account_groups(name, sf_symbol, sort_order, builtin_role) VALUES (?1,?2,?3,?4)",
                    params![name, sym, ord, role],
                )?;
                let id: i64 = tx.query_row(
                    "SELECT id FROM account_groups WHERE (?2 IS NOT NULL AND builtin_role=?2)
                        OR (?2 IS NULL AND builtin_role IS NULL AND name=?1)",
                    params![name, role],
                    |r| r.get(0),
                )?;
                group_map.insert(oid, id);
            }
        }

        // bank connections (by sync key) and accounts (by connection +
        // external_ref): newest creation or deletion wins, deletions cascade
        let conn_map = crate::sync_merge::merge_connections(&tx)?;
        let (acc_map, acc_inserted) =
            crate::sync_merge::merge_accounts(&tx, &conn_map, &group_map, &mut st)?;
        // user groups and account fields (newest edit wins)
        st.groups_updated = crate::user_groups::merge_attached(&tx, &acc_map, &acc_inserted)?;

        let noted_holds = crate::bank_balance::noted_holds(&tx)?;
        // before anything keys on a booking's external id (#3705)
        crate::sync_merge::align_reversal_ids(&tx, &acc_map)?;

        // categories and rules (newest edit wins, deletions stay deleted)
        let cat_map = crate::sync_merge::merge_categories(&tx, &mut st)?;
        let rule_map = crate::sync_merge::merge_rules(&tx, &cat_map, &acc_map, legacy, &mut st)?;
        // bookings only point at live categories and rules
        let cat_map = crate::sync_merge::live_targets(&tx, "categories", &cat_map)?;
        let rule_map = crate::sync_merge::live_targets(&tx, "rules", &rule_map)?;

        // tags (by uuid, newest edit wins), before the bookings that carry them
        crate::tags::merge::merge_attached(&tx)?;
        // savings credits on both sides, before the bookings merge adds or changes them
        let savings_sides = crate::savings::snapshot_merge(&tx, &acc_map)?;
        // bookings, splits and tag sets (newest edit per field wins, deletions stay)
        let booking_map =
            crate::sync_merge::merge_bookings(&tx, &acc_map, &cat_map, &rule_map, &mut st)?;
        crate::connectors::advanzia::matches::merge_attached(&tx, &booking_map)?;
        // refund links only write `refund_links`: the change delta is their count
        let before = tx.total_changes();
        crate::refunds::merge_attached(&tx, &booking_map)?;
        st.refund_links_updated = u32::try_from(tx.total_changes() - before).unwrap_or(u32::MAX);
        crate::offline::loan_payments::merge_attached(&tx, &booking_map)?;
        // linked receipts (by uuid, newest edit wins), after the bookings they hang on
        st.documents_updated = crate::document_links::merge_attached(&tx, &acc_map, &booking_map)?;
        // stored files (#2124), after the accounts and bookings they hang on
        let stored_files = crate::documents::merge::merge_attached(&tx, &acc_map, &booking_map)?;
        crate::loans::merge_attached(&tx, &acc_map)?;
        crate::savings::merge_attached(&tx, &acc_map, &savings_sides)?;
        crate::opening_balance::merge_attached(&tx, &acc_map)?;
        crate::assets::merge_attached(&tx, &acc_map)?;
        crate::crypto::merge_attached(&tx, &acc_map)?;
        crate::security_transactions::merge_attached(&tx, &acc_map)?;
        crate::depot_values::merge_attached(&tx, &acc_map)?;
        // kind, owner, original amount (#2164) – after the values a new kind recomputes
        st.groups_updated += crate::sync_merge::merge_kind_owner_amount(&tx, &acc_map)?;
        st.groups_updated += crate::bank_balance::merge_attached(&tx, &acc_map)?;
        crate::bank_balance::forget_changed_holds(&tx, &noted_holds)?;
        crate::planned::merge_attached(&tx, &acc_map)?;
        crate::standing_orders::unclear::merge_attached(&tx, &acc_map)?;
        crate::asset_classification::store::merge_attached(&tx)?;
        crate::mandates::merge_attached(&tx, &acc_map)?;
        crate::mandates::merge_ack(&tx, &acc_map)?;
        crate::recipients::merge_attached(&tx)?;
        crate::security_symbols::merge_attached(&tx)?;
        crate::security_prices::merge_attached(&tx)?;
        crate::merchants::custom::merge_attached(&tx)?;
        // one device's category or loan link next to the other's split (#1662)
        crate::planning::enforce_split_rules(&tx)?;
        // a login the merge brought back keeps its browser data and password
        Self::keep_stores_in_use(&tx)?;
        let refund_changes: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM main.refund_links WHERE changed_ms > 0",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        st.refund_links_changed = u64::try_from(refund_changes.max(0)).unwrap_or(0);
        tx.commit()?;
        st.documents_updated += stored_files;
        Ok((st, stored_files))
    }
}

/// Result of [`Vault::merge_other_vault`].
#[derive(Debug, Clone, Default, uniffi::Record)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct MergeStats {
    pub accounts_added: u32,
    pub categories_added: u32,
    pub rules_added: u32,
    pub bookings_added: u32,
    pub bookings_updated: u32,
    /// User groups and account fields taken over from the other vault (rows
    /// changed by `user_groups::merge_attached`).
    pub groups_updated: u32,
    /// Refund-link rows taken over from the other vault (`refunds::merge_attached`): a merge
    /// that changed only links still refreshes the booking markers.
    #[uniffi(default = 0)]
    #[cfg_attr(feature = "serde", serde(default))]
    pub refund_links_updated: u32,
    /// Stored documents the merge added or changed, and linked receipts (#590)
    /// whose row was added or changed, by the merge or by a fold after it. A receipt that only lost its booking to a deletion
    /// is not among them: views reload on [`MergeStats::changes`], which
    /// counts the deleted booking.
    #[uniffi(default = 0)]
    #[cfg_attr(feature = "serde", serde(default))]
    pub documents_updated: u32,
    /// Rows this merge changed in the vault (part of [`Vault::change_count`]),
    /// so the app can tell its own changes from merged ones.
    pub changes: u64,
    /// Refund-link rows written or updated during this merge.
    pub refund_links_changed: u64,
}

#[uniffi::export]
impl Vault {
    /// Merges another device's sync snapshot using this vault's own key
    /// (see [`merge_other_vault`](Self::merge_other_vault)).
    pub fn merge_peer_snapshot(&self, other_path: String) -> Result<MergeStats, CoreError> {
        let key = self.kept_key().to_vec();
        self.merge_other_vault(other_path, key)
    }

    /// Merges another vault file (e.g. a copy synced via iCloud) into this one.
    /// Category edits merge per UUID, and deletions stay deleted. Equivalent
    /// rules created on both sides are combined. Missing connections, accounts
    /// and bookings are added; existing bookings (matched by account +
    /// external id, else import fingerprint) take the newest edit per field
    /// (category, note, checked, text, splits, tags). Permanent deletions remain
    /// deleted. Advanzia holds follow the newest reported open/withdrawn state.
    /// Linked receipts (#590) and files stored in the vault (#2124) come over with
    /// their bookings; a deleted one stays deleted.
    pub fn merge_other_vault(
        &self,
        other_path: String,
        key: Vec<u8>,
    ) -> Result<MergeStats, CoreError> {
        let key = Zeroizing::new(key);
        if other_path == self.path {
            return Err(CoreError::InvalidInput {
                message: "cannot merge a vault into itself".into(),
            });
        }
        // Validate key and bring the other file up to the current schema;
        // a file from a v7 build has no uuids before that.
        let legacy = {
            let mut o = Connection::open(&other_path)?;
            Self::apply_key(&o, &key)?;
            let has_uuid =
                crate::schema::has_column(&o, "main", "categories", "uuid").unwrap_or(true);
            let has_notes =
                crate::schema::has_column(&o, "main", "accounts", "note").unwrap_or(true);
            Self::migrate(&mut o)?;
            crate::connectors::advanzia::rekey_gebuhrenfrei(&o)?;
            crate::sync_merge::fill_missing_uuids(&o)?;
            if !has_notes {
                crate::user_groups::mark_old_build_notes(&o)?;
            }
            !has_uuid
        };
        let conn = self.db()?;
        let before = conn.total_changes();
        let links_before = crate::document_links::snapshot(&conn)?;
        let raw_key = raw_key_sql("x'", &key, "'");
        conn.execute(
            "ATTACH DATABASE ?1 AS other KEY ?2",
            params![other_path, &*raw_key],
        )?;
        let res = Self::merge_attached(&conn, legacy);
        let detach_res = conn.execute_batch("DETACH DATABASE other");
        // MoneyMoney twins the merge brought in from a device that did not
        // fetch (best effort, like on open: the merge itself is committed)
        let res = res.and_then(|(mut st, stored_files)| {
            detach_res?;
            let _ = crate::sync_merge::twins::fold_twins(&conn);
            // … and card holds an older build turned into bookings on a switch (#1134)
            let _ = super::connections::drop_switched_holds(&conn);
            // … and depot statements that came without what they say (#2250)
            let _ = crate::connectors::depot_documents::read_merged(&conn);
            // linked receipts the merge took over and those a fold moved
            // after it, each once (best effort, like the folds)
            if let Ok(n) = crate::document_links::changed_since(&conn, &links_before) {
                st.documents_updated = n + stored_files;
            }
            Ok(st)
        });
        // Fold WAL frames into the main file so a plain file copy is complete.
        let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
        let mut stats = res?;
        stats.changes = conn.total_changes() - before;
        if let Some(ms) = crate::clock::clock_off_ms() {
            let minutes_ahead = ms / 60_000;
            record_beside(
                &self.path,
                AppLogEvent::SyncedWithWrongClock { minutes_ahead },
            );
        }
        Ok(stats)
    }
}

#[cfg(test)]
mod merge_tests {
    use super::*;
    use crate::schema::SCHEMA_VERSION;

    fn seed(v: &Vault, checked: bool, note: &str, extra: bool) {
        let c = v.db().unwrap();
        c.execute(
            "INSERT OR IGNORE INTO account_groups(name) VALUES ('G')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT OR IGNORE INTO accounts(group_id, external_ref, name) \
             VALUES ((SELECT id FROM account_groups WHERE name='G'), 'A1', 'Konto')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO transactions(account_id, external_id, booking_date, amount_cents, checked, note) \
             VALUES ((SELECT id FROM accounts LIMIT 1), 'T1', '2024-01-01', -100, ?1, ?2)",
            params![checked, note],
        )
        .unwrap();
        if extra {
            c.execute("INSERT INTO categories(name) VALUES ('Food')", [])
                .unwrap();
            c.execute(
                "INSERT INTO transactions(account_id, external_id, booking_date, amount_cents) \
                 VALUES ((SELECT id FROM accounts LIMIT 1), 'T2', '2024-01-02', -5)",
                [],
            )
            .unwrap();
        }
    }

    #[test]
    fn merges_without_duplicates() {
        let dir = std::env::temp_dir().join(format!("gc-merge-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let key = vec![7u8; 32];
        let a = Vault::open(dir.join("a.db").to_string_lossy().into(), key.clone()).unwrap();
        let b = Vault::open(dir.join("b.db").to_string_lossy().into(), key.clone()).unwrap();
        seed(&a, false, "", false);
        seed(&b, true, "hello", true);
        let st = a.merge_other_vault(b.file_path(), key.clone()).unwrap();
        assert_eq!(st.bookings_added, 1);
        assert_eq!(st.bookings_updated, 1);
        assert_eq!(st.categories_added, 1);
        assert_eq!(st.accounts_added, 0);
        let (n, checked, note): (i64, bool, String) = a
            .db()
            .unwrap()
            .query_row(
                "SELECT (SELECT count(*) FROM transactions), checked, note FROM transactions WHERE external_id='T1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!((n, checked, note.as_str()), (2, true, "hello"));
        // idempotent
        let st2 = a.merge_other_vault(b.file_path(), key).unwrap();
        assert_eq!((st2.bookings_added, st2.bookings_updated), (0, 0));
        let _ = std::fs::remove_dir_all(dir);
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("gc-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn path_in(dir: &std::path::Path, name: &str) -> String {
        dir.join(name).to_string_lossy().into()
    }

    fn count(v: &Vault, sql: &str) -> i64 {
        v.db().unwrap().query_row(sql, [], |r| r.get(0)).unwrap()
    }

    const LIVE_750: &str =
        "SELECT count(*) FROM transactions WHERE deleted_ms IS NULL AND amount_cents = -750";

    fn id_of(v: &Vault, external_id: &str) -> i64 {
        v.db()
            .unwrap()
            .query_row(
                "SELECT id FROM transactions WHERE external_id = ?1",
                [external_id],
                |r| r.get(0),
            )
            .unwrap()
    }

    /// When step 50 as shipped ran on device a (after it shipped, 2026-11-28).
    const A_STEP_50: i64 = 1_796_000_000_000;

    /// What step 50 as shipped left on a device (#2404): the camt booking and,
    /// deleted at `step_50`, its identical twin from the same camt document.
    /// Returns the twin's id.
    fn step_50_left(v: &Vault, step_50: i64) -> String {
        let twin = ing_twins(v);
        v.db()
            .unwrap()
            .execute(
                "UPDATE transactions SET deleted_ms = ?1 WHERE external_id = ?2",
                params![step_50, twin],
            )
            .unwrap();
        twin
    }

    /// Two identical bookings from one camt document (#2404): `camt:P` and
    /// its twin. Returns the twin's id.
    fn ing_twins(v: &Vault) -> String {
        seed(v, false, "", false);
        let twin = crate::connectors::RemoteTransaction {
            booking_date: "2026-11-18".into(),
            value_date: "2026-11-18".into(),
            amount_cents: -750,
            counterparty: "Muster Verein".into(),
            purpose: "Beitrag".into(),
            ..Default::default()
        }
        .content_id(1);
        let c = v.db().unwrap();
        for id in ["camt:P", twin.as_str()] {
            c.execute(
                "INSERT INTO transactions(account_id, external_id, booking_date, value_date,
                     amount_cents, counterparty, purpose)
                 VALUES ((SELECT id FROM accounts LIMIT 1), ?1, '2026-11-18', '2026-11-18',
                         -750, 'Muster Verein', 'Beitrag')",
                [id],
            )
            .unwrap();
        }
        twin
    }

    /// Two devices after step 50 as shipped (#2404). Device a ran it at
    /// [`A_STEP_50`], then step 65, which brought the twin back. Device b ran it
    /// at `b_step_50`; with `b_edits` the camt booking's purpose was edited
    /// there, so step 65, which runs next on b, no longer finds the twin.
    /// Returns the twin's id.
    fn two_devices(
        dir: &std::path::Path,
        b_step_50: i64,
        b_edits: bool,
    ) -> (std::sync::Arc<Vault>, std::sync::Arc<Vault>, String) {
        let key = vec![7u8; 32];
        let a = Vault::open(path_in(dir, "a.db"), key.clone()).unwrap();
        let b = Vault::open(path_in(dir, "b.db"), key).unwrap();
        let twin = step_50_left(&a, A_STEP_50);
        crate::connectors::restore_separate_bookings(&a.db().unwrap()).unwrap();
        step_50_left(&b, b_step_50);
        if b_edits {
            b.update_transaction_text(
                id_of(&b, "camt:P"),
                "Muster Verein".into(),
                "Beitrag Dezember".into(),
            )
            .unwrap();
        }
        crate::connectors::restore_separate_bookings(&b.db().unwrap()).unwrap();
        (a, b, twin)
    }

    /// Merges `a` and `b` in the given order, then back.
    fn merge_both_ways(a: &Vault, b: &Vault, a_first: bool) {
        let key = vec![7u8; 32];
        let (first, second) = if a_first { (a, b) } else { (b, a) };
        first
            .merge_other_vault(second.file_path(), key.clone())
            .unwrap();
        second.merge_other_vault(first.file_path(), key).unwrap();
    }

    /// #2404: a attached receipts to the twin it brought back; b still holds
    /// step 50's deletion, from the same time or later, and its step 65 does
    /// not find the twin (edited purpose). Whichever side merges first, both
    /// keep the twin after the second merge, and a still reaches its receipts.
    #[test]
    fn merge_keeps_a_booking_step_65_brought_back() {
        for b_step_50 in [A_STEP_50, A_STEP_50 + 86_400_000] {
            for a_first in [true, false] {
                let case = format!("b's step 50 {b_step_50}, a first: {a_first}");
                let dir = temp_dir("restore");
                let (a, b, twin) = two_devices(&dir, b_step_50, true);
                let on_a = id_of(&a, &twin);
                let link = a
                    .attach_document_link(on_a, "https://beleg.example/b".into(), "Beleg B".into())
                    .unwrap();
                let file = a
                    .attach_document_to_booking(on_a, "b.pdf".into(), b"%PDF-1.4 B".to_vec())
                    .unwrap();
                merge_both_ways(&a, &b, a_first);
                for v in [&a, &b] {
                    assert_eq!(count(v, LIVE_750), 2, "{case}");
                }
                let docs = |v: &Vault| -> Vec<(i64, String)> {
                    v.list_documents_for_booking(id_of(v, &twin))
                        .unwrap()
                        .into_iter()
                        .map(|d| (d.id, d.title))
                        .collect()
                };
                let on_a: Vec<i64> = docs(&a).into_iter().map(|d| d.0).collect();
                assert!(on_a.contains(&link) && on_a.contains(&file), "{case}");
                // the link and the stored file travel (#2124)
                let mut on_b: Vec<String> = docs(&b).into_iter().map(|d| d.1).collect();
                on_b.sort();
                assert_eq!(on_b, ["Beleg B", "b"], "{case}");
                crate::sync_merge::assert_converged(&a, &b);
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    /// #2404: a deletion after step 65 brought the twin back wins against b's
    /// later step 50 and step 65, whether or not that finds the twin.
    #[test]
    fn merge_keeps_a_deletion_made_after_step_65() {
        for b_edits in [false, true] {
            for a_first in [true, false] {
                let case = format!("b edits: {b_edits}, a first: {a_first}");
                let dir = temp_dir("restore-del");
                let (a, b, twin) = two_devices(&dir, A_STEP_50 + 86_400_000, b_edits);
                // the user merges it away as a duplicate, or a fetch removes it
                let on_a = id_of(&a, &twin);
                crate::sync_merge::soft_delete_booking(&a.db().unwrap(), on_a).unwrap();
                merge_both_ways(&a, &b, a_first);
                for v in [&a, &b] {
                    assert_eq!(count(v, LIVE_750), 1, "{case}");
                }
                crate::sync_merge::assert_converged(&a, &b);
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    /// #2404: before step 65, the user merged the twins by hand on b
    /// (`merge_possible_duplicate`) and then edited category, note and check
    /// mark (`marks`) or the purpose (`text`) of the booking kept; a brought
    /// the twin back. While the booking kept has the twin's text, step 65 on b
    /// leaves the merge alone and it wins against a, whichever side merges
    /// first. With its text edited, the merge is no longer told apart from
    /// another booking of that day: in doubt the twin comes back on both.
    #[test]
    fn step_65_and_a_merge_by_hand_from_before_it() {
        for (marks, text, live) in [
            (false, false, 1),
            (true, false, 1),
            (false, true, 2),
            (true, true, 2),
        ] {
            for a_first in [true, false] {
                let case = format!("marks: {marks}, text: {text}, a first: {a_first}");
                let dir = temp_dir("restore-by-hand");
                let key = vec![7u8; 32];
                let a = Vault::open(path_in(&dir, "a.db"), key.clone()).unwrap();
                let b = Vault::open(path_in(&dir, "b.db"), key).unwrap();
                step_50_left(&a, A_STEP_50);
                crate::connectors::restore_separate_bookings(&a.db().unwrap()).unwrap();
                ing_twins(&b);
                let pair = b.possible_duplicates().unwrap().remove(0);
                b.merge_possible_duplicate(pair.bank.booking_id, pair.imported.booking_id, true)
                    .unwrap();
                let kept = id_of(&b, "camt:P");
                // builds from before step 65 stamped every field, also an untouched empty one
                b.db()
                    .unwrap()
                    .execute(
                        "UPDATE transactions SET category_ms = text_ms, note_ms = text_ms,
                                checked_ms = text_ms WHERE id = ?1",
                        [kept],
                    )
                    .unwrap();
                if marks {
                    let category = {
                        let c = b.db().unwrap();
                        c.execute("INSERT INTO categories(name) VALUES ('Verein')", [])
                            .unwrap();
                        c.last_insert_rowid()
                    };
                    b.set_transaction_category(kept, Some(category)).unwrap();
                    b.update_transaction_note(kept, "geprüft".into()).unwrap();
                    b.set_transaction_checked(kept, true).unwrap();
                }
                if text {
                    b.update_transaction_text(
                        kept,
                        "Muster Verein".into(),
                        "Beitrag Dezember".into(),
                    )
                    .unwrap();
                }
                // the upgrade to step 65 on b, which does not undo the merge
                crate::connectors::restore_separate_bookings(&b.db().unwrap()).unwrap();
                assert_eq!(count(&b, LIVE_750), 1, "{case}");
                merge_both_ways(&a, &b, a_first);
                for v in [&a, &b] {
                    assert_eq!(count(v, LIVE_750), live, "{case}");
                }
                crate::sync_merge::assert_converged(&a, &b);
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    /// #2404: another payment of the same day and amount on b, its text edited
    /// just before b's step 50 and category, note and check mark after, is no
    /// sign of a merge by hand: step 65 brings the twin back on b too, and both
    /// devices keep it with the receipt a linked, whichever side merges first.
    #[test]
    fn another_booking_edited_at_step_50_does_not_hide_the_twin() {
        for a_first in [true, false] {
            let case = format!("a first: {a_first}");
            let dir = temp_dir("restore-other");
            let key = vec![7u8; 32];
            let a = Vault::open(path_in(&dir, "a.db"), key.clone()).unwrap();
            let b = Vault::open(path_in(&dir, "b.db"), key).unwrap();
            let twin = step_50_left(&a, A_STEP_50);
            crate::connectors::restore_separate_bookings(&a.db().unwrap()).unwrap();
            let b_step_50 = A_STEP_50 + 86_400_000;
            step_50_left(&b, b_step_50);
            b.db()
                .unwrap()
                .execute(
                    "INSERT INTO transactions(account_id, external_id, booking_date, value_date,
                         amount_cents, counterparty, purpose, text_ms, category_ms, note_ms, checked_ms)
                     VALUES ((SELECT id FROM accounts LIMIT 1), 'camt:Q', '2026-11-18', '2026-11-18',
                             -750, 'Andere GmbH', 'Rechnung 7', ?1, ?2, ?2, ?2)",
                    params![b_step_50 - 1_000, b_step_50 + 60_000],
                )
                .unwrap();
            crate::connectors::restore_separate_bookings(&b.db().unwrap()).unwrap();
            a.attach_document_link(
                id_of(&a, &twin),
                "https://beleg.example/b".into(),
                "Beleg B".into(),
            )
            .unwrap();
            merge_both_ways(&a, &b, a_first);
            for v in [&a, &b] {
                assert_eq!(count(v, LIVE_750), 3, "{case}");
                let docs: Vec<String> = v
                    .list_documents_for_booking(id_of(v, &twin))
                    .unwrap()
                    .into_iter()
                    .map(|d| d.title)
                    .collect();
                assert_eq!(docs, ["Beleg B"], "{case}");
            }
            crate::sync_merge::assert_converged(&a, &b);
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn merge_peer_snapshot_uses_own_key() {
        let dir = temp_dir("peer");
        let a = Vault::open(path_in(&dir, "a.db"), vec![7u8; 32]).unwrap();
        let b = Vault::open(path_in(&dir, "b.db"), vec![7u8; 32]).unwrap();
        seed(&b, false, "", true);
        let st = a.merge_peer_snapshot(b.file_path()).unwrap();
        assert!(st.bookings_added >= 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn merge_peer_snapshot_rejects_other_key() {
        let dir = temp_dir("peer-key");
        let a = Vault::open(path_in(&dir, "a.db"), vec![7u8; 32]).unwrap();
        let b = Vault::open(path_in(&dir, "b.db"), vec![8u8; 32]).unwrap();
        seed(&b, false, "", true);
        b.checkpoint().unwrap();
        assert!(matches!(
            a.merge_peer_snapshot(b.file_path()),
            Err(CoreError::WrongKey)
        ));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn write_snapshot_round_trips() {
        let dir = temp_dir("snap");
        let a = Vault::open(path_in(&dir, "a.db"), vec![7u8; 32]).unwrap();
        seed(&a, true, "note", true);
        let snap = path_in(&dir, "snap.girocrab");
        a.write_snapshot(snap.clone()).unwrap();
        // a second write replaces the first
        a.write_snapshot(snap.clone()).unwrap();
        let s = Vault::open(snap, vec![7u8; 32]).unwrap();
        let q = "SELECT count(*) FROM transactions";
        assert_eq!(count(&s, q), count(&a, q));
        assert_eq!(count(&s, "PRAGMA user_version"), SCHEMA_VERSION);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Tables, indexes and every row arrive, and the vault is not left inside a transaction.
    #[test]
    fn write_snapshot_copies_schema_and_all_rows() {
        let dir = temp_dir("snap-all");
        let a = Vault::open(path_in(&dir, "a.db"), vec![7u8; 32]).unwrap();
        a.seed_demo_data().unwrap();
        let snap = path_in(&dir, "snap.girocrab");
        a.write_snapshot(snap.clone()).unwrap();
        let content = |db: &Connection| -> Vec<(String, Option<String>, i64)> {
            let objects: Vec<(String, String, Option<String>)> = db
                .prepare("SELECT type, name, sql FROM sqlite_master ORDER BY type, name")
                .unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            let rows = |kind: &str, name: &str| match kind {
                "table" => db
                    .query_row(&format!("SELECT count(*) FROM \"{name}\""), [], |r| {
                        r.get(0)
                    })
                    .unwrap(),
                _ => 0,
            };
            objects
                .into_iter()
                .map(|(kind, name, sql)| (name.clone(), sql, rows(&kind, &name)))
                .collect()
        };
        // read without `Vault::open`, which would add missing parts of the schema
        let copy = Connection::open(&snap).unwrap();
        Vault::apply_key(&copy, &[7u8; 32]).unwrap();
        let db = a.db().unwrap();
        assert!(db.is_autocommit());
        assert_eq!(content(&copy), content(&db));
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The export fails halfway: the vault stays usable and the next copy works.
    #[test]
    fn a_failed_export_leaves_no_transaction_behind() {
        let dir = temp_dir("snap-fail");
        let a = Vault::open(path_in(&dir, "a.db"), vec![7u8; 32]).unwrap();
        {
            let db = a.db().unwrap();
            // the export cannot create a table that is already there
            db.execute_batch(
                "ATTACH DATABASE ':memory:' AS snap KEY ''; CREATE TABLE snap.accounts(x);",
            )
            .unwrap();
            assert!(Vault::export_at_once(&db, "SELECT sqlcipher_export('snap')").is_err());
            assert!(db.is_autocommit());
            db.execute_batch("DETACH DATABASE snap").unwrap();
        }
        a.write_snapshot(path_in(&dir, "snap.girocrab")).unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn write_snapshot_is_consistent_during_writes() {
        let dir = temp_dir("snap-busy");
        let a = Vault::open(path_in(&dir, "a.db"), vec![7u8; 32]).unwrap();
        seed(&a, false, "", false);
        let writer = {
            let a = a.clone();
            std::thread::spawn(move || {
                for i in 0..500 {
                    a.db()
                        .unwrap()
                        .execute(
                            "INSERT INTO transactions(account_id, external_id, booking_date, amount_cents) \
                             VALUES ((SELECT id FROM accounts LIMIT 1), ?1, '2024-02-01', -1)",
                            params![format!("W{i}")],
                        )
                        .unwrap();
                }
            })
        };
        for i in 0..5 {
            let snap = path_in(&dir, &format!("snap{i}.girocrab"));
            a.write_snapshot(snap.clone()).unwrap();
            let s = Vault::open(snap, vec![7u8; 32]).unwrap();
            let ok: String = s
                .db()
                .unwrap()
                .query_row("PRAGMA integrity_check", [], |r| r.get(0))
                .unwrap();
            assert_eq!(ok, "ok");
        }
        writer.join().unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn change_count_moves_on_writes_only() {
        let dir = temp_dir("changes");
        let a = Vault::open(path_in(&dir, "a.db"), vec![7u8; 32]).unwrap();
        let before = a.change_count();
        count(&a, "SELECT count(*) FROM transactions");
        assert_eq!(a.change_count(), before);
        seed(&a, false, "", false);
        assert!(a.change_count() > before);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn merge_reports_the_rows_it_changed() {
        let dir = temp_dir("merge-changes");
        let a = Vault::open(path_in(&dir, "a.db"), vec![7u8; 32]).unwrap();
        let b = Vault::open(path_in(&dir, "b.db"), vec![7u8; 32]).unwrap();
        seed(&b, true, "hello", true);
        let before = a.change_count();
        let st = a.merge_peer_snapshot(b.file_path()).unwrap();
        assert!(st.changes > 0);
        assert_eq!(a.change_count() - before, st.changes);
        let again = a.merge_peer_snapshot(b.file_path()).unwrap();
        assert_eq!(again.changes, 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn rekey_updates_kept_key() {
        let dir = temp_dir("rekey");
        let a = Vault::open(path_in(&dir, "a.db"), vec![7u8; 32]).unwrap();
        seed(&a, false, "", false);
        a.rekey(vec![9u8; 32]).unwrap();
        let snap = path_in(&dir, "snap.girocrab");
        a.write_snapshot(snap.clone()).unwrap();
        assert!(Vault::open(snap.clone(), vec![7u8; 32]).is_err());
        assert!(Vault::open(snap, vec![9u8; 32]).is_ok());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// CodeRabbit (#1852): a merge that brings only a refund link reports it on its own.
    #[test]
    fn merge_counts_refund_link_rows() {
        let dir = temp_dir("merge-refunds");
        let a = Vault::open(path_in(&dir, "a.db"), vec![7u8; 32]).unwrap();
        let b = Vault::open(path_in(&dir, "b.db"), vec![7u8; 32]).unwrap();
        let account = a
            .create_offline_account(
                "W".into(),
                crate::models::AccountKind::Cash,
                "EUR".into(),
                0,
            )
            .unwrap();
        let setup = |cents| crate::offline::ManualBookingSetup {
            booking_date: "2026-01-10".into(),
            amount_cents: cents,
            counterparty: "Shop".into(),
            purpose: String::new(),
            category_id: None,
            note: String::new(),
        };
        let o = a.save_manual_booking(account, None, setup(-100)).unwrap();
        let r = a.save_manual_booking(account, None, setup(100)).unwrap();
        let first = b.merge_other_vault(a.file_path(), vec![7; 32]).unwrap();
        assert_eq!(first.refund_links_updated, 0);
        a.link_refund(r, String::new(), o, String::new()).unwrap();
        let st = b.merge_other_vault(a.file_path(), vec![7; 32]).unwrap();
        assert!(st.refund_links_updated > 0);
        let again = b.merge_other_vault(a.file_path(), vec![7; 32]).unwrap();
        assert_eq!(again.refund_links_updated, 0);
        let _ = std::fs::remove_dir_all(dir);
    }
}
