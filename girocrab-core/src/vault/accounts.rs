//! Bank logins, accounts, account groups, holdings and balance history.

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension, params};

use super::Vault;
use crate::bank_balance::REPORTED_CARD_ZERO;
use crate::connectors::depot_documents;
use crate::error::{CoreError, CoreResult};
use crate::i18n::{role_name, tr, trf};
use crate::models::*;

/// The account's own switch for historical totals (`a`, its user group `g`),
/// ignoring archive status (#2781); `excluded_from_total` adds the groups a
/// parent group excludes.
pub(crate) const IN_HISTORY_SQL: &str = "(a.include_in_total AND IFNULL(g.include_in_total, 1))";

/// The account's own switch for the overall total (`a`, its user group `g`);
/// `excluded_from_total` adds the groups a parent group excludes. Includes the
/// per-account switch `a.include_in_total` (#337).
pub(crate) const IN_TOTAL_SQL: &str =
    "(a.include_in_total AND IFNULL(g.include_in_total, 1) AND a.archived_unix IS NULL)";

/// Setting with the browser data stores of deleted logins (one identifier per line,
/// #3001): the app removes them and takes them off the list.
pub(crate) const PORTAL_STORES_REMOVED: &str = "web.portal_store.removed";
/// Which order put each of them there (`<identifier> <order>` per line). Kept apart from the
/// list: an app version without orders takes a line it cannot read off without removing anything.
const PORTAL_STORE_ORDERS: &str = "web.portal_store.removed_orders";

/// A browser data store the app still has to remove.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PortalStoreRemoval {
    pub store_id: String,
    /// New each time the store is listed, so that a finished removal takes off only what it was
    /// asked for. `None`: listed by an app version without orders.
    pub order: Option<String>,
}

impl Vault {
    /// Puts a browser-store identifier on the removal list, or renews its order if it is there.
    /// Caller holds the database lock (and transaction): purge and app queueing
    /// both use this, so neither overwrites the other's entry (#3001, #3805).
    pub(crate) fn add_portal_store_removal(db: &Connection, store_id: &str) -> CoreResult<()> {
        if store_id.is_empty() {
            return Ok(());
        }
        let mut listed = Self::portal_store_removals_inner(db)?;
        let order = Some(uuid::Uuid::new_v4().to_string());
        match listed.iter_mut().find(|r| r.store_id == store_id) {
            Some(removal) => removal.order = order,
            None => listed.push(PortalStoreRemoval {
                store_id: store_id.to_string(),
                order,
            }),
        }
        Self::set_portal_store_removals(db, &listed)
    }

    fn portal_store_removals_inner(db: &Connection) -> CoreResult<Vec<PortalStoreRemoval>> {
        let listed = Self::setting_inner(db, PORTAL_STORES_REMOVED)?.unwrap_or_default();
        let orders = Self::setting_inner(db, PORTAL_STORE_ORDERS)?.unwrap_or_default();
        let orders: HashMap<&str, &str> =
            orders.lines().filter_map(|l| l.rsplit_once(' ')).collect();
        Ok(listed
            .lines()
            .filter(|l| !l.is_empty())
            .map(|store| PortalStoreRemoval {
                store_id: store.to_string(),
                order: orders.get(store).map(|o| o.to_string()),
            })
            .collect())
    }

    fn set_portal_store_removals(db: &Connection, listed: &[PortalStoreRemoval]) -> CoreResult<()> {
        let stores: Vec<&str> = listed.iter().map(|r| r.store_id.as_str()).collect();
        let orders: Vec<String> = listed
            .iter()
            .filter_map(|r| Some(format!("{} {}", r.store_id, r.order.as_ref()?)))
            .collect();
        // the list last: an order without its entry does no harm
        Self::set_setting_inner(db, PORTAL_STORE_ORDERS, &orders.join("\n"))?;
        Self::set_setting_inner(db, PORTAL_STORES_REMOVED, &stores.join("\n"))
    }

    /// Fills `initial_balance_cents` from the largest historical absolute
    /// balance, reconstructed backwards from the current balance over the
    /// account's own bookings. Never overwrites an existing value, nor an
    /// amount the user cleared (stamped, #2164); the derived one is not stamped.
    pub(crate) fn derive_initial_balance(conn: &Connection, account_id: i64) -> CoreResult<()> {
        let (balance, existing, cleared): (i64, Option<i64>, bool) = conn.query_row(
            "SELECT balance_cents, initial_balance_cents, initial_balance_ms > 0 FROM accounts WHERE id = ?1",
            [account_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        if existing.is_some() || cleared {
            return Ok(());
        }
        let mut stmt = conn.prepare("SELECT amount_cents FROM transactions WHERE account_id = ?1 AND deleted_ms IS NULL ORDER BY booking_date DESC, id DESC")?;
        let amounts: Vec<i64> = stmt
            .query_map([account_id], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        if amounts.is_empty() {
            return Ok(());
        }
        let mut running = balance;
        let mut max_abs = running.abs();
        for a in amounts {
            running -= a; // balance before this booking
            max_abs = max_abs.max(running.abs());
        }
        if max_abs > 0 {
            conn.execute(
                "UPDATE accounts SET initial_balance_cents = ?1 WHERE id = ?2",
                params![max_abs, account_id],
            )?;
        }
        Ok(())
    }

    pub(crate) fn ensure_group(
        conn: &Connection,
        name: &str,
        symbol: &str,
        order: i32,
    ) -> CoreResult<i64> {
        if let Some(id) = conn
            .query_row(
                "SELECT id FROM account_groups WHERE builtin_role = ?1",
                [name],
                |r| r.get(0),
            )
            .optional()?
        {
            return Ok(id);
        }
        conn.execute(
            "INSERT INTO account_groups(name, sf_symbol, sort_order, builtin_role) VALUES (?1, ?2, ?3, ?1)",
            params![name, symbol, order],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Adds a bank login or returns the existing one with the same provider and
    /// login (`(id, created)`).
    pub(crate) fn add_bank_connection_inner(
        conn: &Connection,
        connector: ConnectorKind,
        display_name: String,
        login_name: String,
    ) -> CoreResult<(i64, bool)> {
        Self::add_bank_connection_keyed(
            conn,
            connector,
            connector.as_str(),
            None,
            display_name,
            login_name,
        )
    }

    /// Like `add_bank_connection_inner`, with an explicit connector key
    /// (`fints:<blz>` for generic FinTS banks) and bank code.
    pub(crate) fn add_bank_connection_keyed(
        conn: &Connection,
        connector: ConnectorKind,
        key: &str,
        bank_code: Option<&str>,
        display_name: String,
        login_name: String,
    ) -> CoreResult<(i64, bool)> {
        if connector == ConnectorKind::Dab
            && !crate::connectors::dab::AVAILABLE
            && !crate::demo::is_magic_demo_login(&login_name)
        {
            return Err(crate::connectors::dab::unavailable());
        }
        let info = crate::connectors::descriptor(connector);
        let login_name = super::connections::normalize_login(connector, &login_name);
        // Same provider + same login: update instead of creating a duplicate.
        // A live match wins over a deleted one; a deleted one is revived.
        let existing: Vec<(i64, String, bool)> = {
            let mut st = conn.prepare(
                // includes soft-deleted rows
                "SELECT id, login_name, deleted_ms IS NOT NULL FROM bank_connections
                 WHERE connector = ?1 ORDER BY deleted_ms IS NOT NULL, id",
            )?;

            st.query_map([key], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<Result<Vec<_>, _>>()?
        };
        if let Some((id, _, deleted)) = existing.iter().find(|(_, l, _)| {
            !login_name.is_empty()
                && super::connections::normalize_login(connector, l)
                    .eq_ignore_ascii_case(&login_name)
        }) {
            if !display_name.trim().is_empty() {
                let old_name: String = conn.query_row(
                    "SELECT display_name FROM bank_connections WHERE id = ?1",
                    [id],
                    |r| r.get(0),
                )?;
                conn.execute(
                    "UPDATE bank_connections SET display_name = ?1 WHERE id = ?2",
                    params![display_name.trim(), id],
                )?;
                // Accounts kept from the earlier login show `accounts.bank_name`: it
                // follows the new name like on a rename (`update_bank_connection`).
                conn.execute(
                    "UPDATE accounts SET bank_name = ?1
                     WHERE connection_id = ?2 AND bank_name IN (?3, ?4, '') AND bank_name <> ?1",
                    params![display_name.trim(), id, old_name, info.name],
                )?;
            }
            if *deleted {
                crate::sync_merge::revive_connection(conn, *id)?;
                return Ok((*id, true));
            }
            return Ok((*id, false));
        }
        let bank_code = bank_code.unwrap_or(&info.bank_code);
        let sync_key = crate::sync_merge::new_connection_key(conn, key, &login_name, bank_code)?;
        conn.execute(
            "INSERT INTO bank_connections(connector, display_name, login_name, bank_code, sf_symbol, created_ms, sync_key, sync_origins) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, json_array(lower(hex(randomblob(16)))))",
            params![
                key,
                if display_name.trim().is_empty() { info.name.clone() } else { display_name },
                login_name,
                bank_code,
                info.sf_symbol,
                crate::dates::now_ms(),
                sync_key
            ],
        )?;
        let id = conn.last_insert_rowid();
        Self::clear_reused_id(conn, id)?;
        Ok((id, true))
    }

    fn delete_account_rows(db: &Connection, account_id: i64) -> Result<(), CoreError> {
        crate::sync_merge::soft_delete_account(db, account_id)
    }

    fn purge_connection(db: &Connection, connection_id: i64) -> Result<(), CoreError> {
        crate::sync_merge::soft_delete_connection(db, connection_id)?;
        crate::loans::refresh_all(db)?;
        Self::purge_connection_secrets(db, connection_id)
    }

    /// After a restore or merge: a login that came back keeps its browser data (and password), so
    /// what it uses is no longer to be removed.
    pub(crate) fn keep_stores_in_use(db: &Connection) -> Result<(), CoreError> {
        let listed = Self::portal_store_removals_inner(db)?;
        let left = Self::without_stores_in_use(db, &listed)?;
        if left != listed {
            Self::set_portal_store_removals(db, &left)?;
        }
        Ok(())
    }

    /// The entries of `listed` that no live login keeps its browser data or password under.
    fn without_stores_in_use(
        db: &Connection,
        listed: &[PortalStoreRemoval],
    ) -> CoreResult<Vec<PortalStoreRemoval>> {
        let mut left = Vec::new();
        for removal in listed {
            let store = removal.store_id.as_str();
            let own_store: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM settings
                  WHERE key LIKE 'web.portal_store.%' AND key <> ?1 AND value = ?2)",
                [PORTAL_STORES_REMOVED, store],
                |r| r.get(0),
            )?;
            if !own_store && !crate::connectors::advanzia::profile_in_use(db, store)? {
                left.push(removal.clone());
            }
        }
        Ok(left)
    }

    /// Removes the device-local settings of deleted login `connection_id`: stored
    /// PIN, RAH-10 keys, TAN choice, portal cookies, its Enable Banking application, document
    /// settings and the account choice. Runs for local deletes and for deletions a merge brings in.
    pub(crate) fn purge_connection_secrets(
        db: &Connection,
        connection_id: i64,
    ) -> Result<(), CoreError> {
        Self::clear_connection_settings(db, connection_id)?;
        // the account choice of this login (#346): a re-added login starts fresh,
        // while a live twin with the same login keeps its choice
        let sel = crate::connectors::account_selection::key(db, connection_id)?;
        let others: Vec<i64> = {
            let mut stmt = db
                .prepare("SELECT id FROM bank_connections WHERE deleted_ms IS NULL AND id <> ?1")?;
            let rows = stmt.query_map([connection_id], |r| r.get(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        let mut shared = false;
        for other in others {
            if crate::connectors::account_selection::key(db, other)? == sel {
                shared = true;
                break;
            }
        }
        if !shared {
            db.execute(
                "DELETE FROM settings WHERE key = ?1 OR substr(key, 1, length(?1) + 8) = ?1 || ':reopen:'",
                [sel],
            )?;
        }
        Ok(())
    }

    /// SQLite gives the id of a removed row away again: every new row starts with this, before
    /// anything is stored for it. Also removes how the former login was fetched, which a
    /// deleted login keeps for the case that it is added again.
    pub(crate) fn clear_reused_id(db: &Connection, connection_id: i64) -> Result<(), CoreError> {
        Self::clear_connection_settings(db, connection_id)?;
        for prefix in [
            "comdirect.postbox",
            "comdirect.postbox.last",
            "comdirect.postbox.failed",
            // written by the front ends
            "sync.schedule",
            "sync.all_excluded",
            "sync.all_includes_portal",
            "autoSync.attempt",
            "autoSync.sca_block",
        ] {
            db.execute(
                "DELETE FROM settings WHERE key = ?1",
                [format!("{prefix}.{connection_id}")],
            )?;
        }
        Ok(())
    }

    /// The part of [`Self::purge_connection_secrets`] stored under the row id.
    fn clear_connection_settings(db: &Connection, connection_id: i64) -> Result<(), CoreError> {
        db.execute(
            "DELETE FROM settings WHERE key IN (?1, ?2, ?3, ?4, ?5)",
            params![
                format!("fints.rah10.private.{connection_id}"),
                format!("fints.rah10.counter.{connection_id}"),
                format!("fints.rah10.bank_keys.{connection_id}"),
                format!("fints.tan_medium.{connection_id}"),
                format!("fints.tan_function.{connection_id}")
            ],
        )?;
        db.execute(
            "DELETE FROM settings WHERE key = ?1",
            [crate::connectors::fints::customer_id_key(connection_id)],
        )?;
        // portal session cookies the Linux front end keeps per login; dropped here
        // so cleanup does not depend on which UI path deleted the login
        db.execute(
            "DELETE FROM settings WHERE key = ?1",
            [format!("web.secret_cookies.{connection_id}")],
        )?;
        // the login's own browser data store on Apple platforms (#3001): its identifier
        // moves to the list of stores the app still has to remove
        let store_key = format!("web.portal_store.{connection_id}");
        if let Some(store) = Self::setting_inner(db, &store_key)? {
            Self::add_portal_store_removal(db, &store)?;
            db.execute("DELETE FROM settings WHERE key = ?1", [store_key])?;
        }
        // stored secrets of this connection (PIN, portal user name `pin.conn.<id>.login`);
        // the soft delete blanked the session (state_json)
        db.execute(
            "DELETE FROM settings WHERE key = ?1 OR substr(key, 1, length(?1) + 1) = ?1 || '.'",
            [super::connections::pin_key(connection_id)],
        )?;
        // document retrieval switch and catch-up days of this login
        crate::connectors::clear_documents_settings(db, connection_id)?;
        crate::connectors::sharinbox::clear_rights_setting(db, connection_id)?;
        // its pending full fetch (#1043)
        crate::connectors::history::clear(db, connection_id)?;
        // its own Enable Banking application (#824)
        super::enable_banking_apps::forget(db, connection_id)?;
        // its own PayPal credentials (#1846)
        super::paypal_logins::forget(db, connection_id)?;
        Ok(())
    }

    /// Puts an account into `kind` with everything that hangs on it: its
    /// "by kind" sidebar section, depot history, Sachwerte and loan values.
    /// `stamp` is the sync stamp a merge takes over; `None` is a local edit,
    /// stamped only when the kind really changes (an edit is always newer than
    /// the kind it replaces, like the note). False: no such account.
    pub(crate) fn apply_account_kind(
        tx: &Connection,
        account_id: i64,
        kind: AccountKind,
        stamp: Option<i64>,
    ) -> CoreResult<bool> {
        // valued by its items or loan terms until now (see below)
        let valued = crate::assets::is_tangible(tx, account_id)?
            || crate::loans::is_manual_loan(tx, account_id)?;
        // The "by kind" sidebar sections are the `account_groups`: move the
        // account into the section of its new kind (#575).
        let (group, sym, order) = crate::connectors::group_for(kind);
        let gid = Self::ensure_group(tx, group, sym, order)?;
        // MoneyMoney twins folded into it, found while the kinds still match
        let twins = crate::sync_merge::twins::folded_twins_of(tx, account_id)?;
        let n = match stamp {
            None => tx.execute(
                "UPDATE accounts SET group_id = ?2, kind = ?1,
                        kind_ms = CASE WHEN kind IS ?1 THEN kind_ms ELSE next_version_stamp(kind_ms) END,
                        include_in_total = CASE WHEN ?1 = 'order' AND kind <> 'order' AND total_ms = 0 THEN 0 ELSE include_in_total END,
                        total_ms = CASE WHEN ?1 = 'order' AND kind <> 'order' AND total_ms = 0 AND include_in_total <> 0 THEN next_version_stamp(total_ms) ELSE total_ms END
                  WHERE id = ?3",
                params![kind.as_str(), gid, account_id],
            )?,
            Some(ms) => tx.execute(
                "UPDATE accounts SET kind = ?1, group_id = ?2, kind_ms = ?4 WHERE id = ?3",
                params![kind.as_str(), gid, account_id, ms],
            )?,
        };
        if n == 0 {
            return Ok(false);
        }
        // Without an IBAN a twin matches its bank account by kind and number:
        // the folded twins take the new kind along, so later edits made on
        // them on other devices still find the bank account (#2164).
        for twin in twins {
            tx.execute(
                "UPDATE accounts SET kind = ?2 WHERE id = ?1",
                params![twin, kind.as_str()],
            )?;
        }
        // a depot's value history counts only while it is one (#578)
        crate::depot_values::rebuild(tx, account_id, None)?;
        // Sachwerte accounts and manual loans value themselves only while
        // they keep their kind: recompute the balance on the way in and out.
        crate::assets::refresh_balances(tx)?;
        crate::loans::refresh_all(tx)?;
        let still = crate::assets::is_tangible(tx, account_id)?
            || crate::loans::is_manual_loan(tx, account_id)?;
        if valued && !still {
            crate::opening_balance::recompute(tx, account_id)?;
        }
        Ok(true)
    }
}

#[uniffi::export]
impl Vault {
    // ---------------------------------------------------------------- bank connections

    pub fn list_bank_connections(&self) -> Result<Vec<BankConnection>, CoreError> {
        let db = self.db()?;
        let mut stmt = db.prepare(
            "SELECT id, connector, display_name, login_name, bank_code, sf_symbol, last_sync_unix,
                    EXISTS (SELECT 1 FROM accounts a WHERE a.connection_id = bank_connections.id AND a.deleted_ms IS NULL)
                      AND NOT EXISTS (SELECT 1 FROM accounts a WHERE a.connection_id = bank_connections.id AND a.deleted_ms IS NULL AND a.archived_unix IS NULL)
             FROM bank_connections WHERE deleted_ms IS NULL ORDER BY id",
        )?;
        let rows = stmt.query_map([], |r| {
            let kind: String = r.get(1)?;
            Ok((
                kind,
                BankConnection {
                    id: r.get(0)?,
                    connector: ConnectorKind::VolksbankKasselGoettingen,
                    display_name: r.get(2)?,
                    login_name: r.get(3)?,
                    bank_code: r.get(4)?,
                    sf_symbol: r.get(5)?,
                    last_sync_unix: r.get(6)?,
                    all_accounts_archived: r.get(7)?,
                },
            ))
        })?;
        let mut out = vec![];
        for row in rows {
            let (kind, mut c) = row?;
            if let Some(k) = ConnectorKind::from_str(&kind) {
                c.connector = k;
                out.push(c);
            }
        }
        Ok(out)
    }

    /// Queues a browser data store for removal by the app (#3001) in one
    /// transaction, so a deletion that purges its login meanwhile cannot lose
    /// this or its own identifier.
    pub fn queue_portal_store_removal(&self, store_id: String) -> Result<(), CoreError> {
        let db = self.db()?;
        let tx = db.unchecked_transaction()?;
        Self::add_portal_store_removal(&tx, &store_id)?;
        tx.commit()?;
        Ok(())
    }

    /// The browser data stores the app still has to remove, each with the order that listed it.
    /// Leaves out what a live login uses, should it still be listed (`keep_stores_in_use` failed).
    pub fn portal_store_removals(&self) -> Result<Vec<PortalStoreRemoval>, CoreError> {
        let db = self.db()?;
        let listed = Self::portal_store_removals_inner(&db)?;
        Self::without_stores_in_use(&db, &listed)
    }

    /// Takes what the app removed off the list in one transaction. An entry listed anew
    /// meanwhile has another order and stays: its login may have left new data behind.
    pub fn acknowledge_portal_store_removals(
        &self,
        removals: Vec<PortalStoreRemoval>,
    ) -> Result<(), CoreError> {
        let db = self.db()?;
        let tx = db.unchecked_transaction()?;
        let mut listed = Self::portal_store_removals_inner(&tx)?;
        listed.retain(|r| !removals.contains(r));
        Self::set_portal_store_removals(&tx, &listed)?;
        tx.commit()?;
        Ok(())
    }

    /// Takes store identifiers off the list in one transaction, whatever order listed them;
    /// others stay. After a removal use [`Self::acknowledge_portal_store_removals`].
    pub fn forget_portal_store_removals(&self, store_ids: Vec<String>) -> Result<(), CoreError> {
        if store_ids.is_empty() {
            return Ok(());
        }
        let db = self.db()?;
        let tx = db.unchecked_transaction()?;
        let mut listed = Self::portal_store_removals_inner(&tx)?;
        listed.retain(|r| !store_ids.contains(&r.store_id));
        Self::set_portal_store_removals(&tx, &listed)?;
        tx.commit()?;
        Ok(())
    }

    /// Claims the browser data store of portal login `connection_id` (#3001) in one
    /// transaction: an existing valid UUID is returned while the login exists; otherwise
    /// `candidate` is stored. A deleted login never gets a store: an existing UUID is
    /// queued for removal and its mapping cleared. `None` means no store can be bound.
    pub fn claim_portal_store(
        &self,
        connection_id: i64,
        candidate: String,
    ) -> Result<Option<String>, CoreError> {
        let db = self.db()?;
        let tx = db.unchecked_transaction()?;
        let alive: bool = tx
            .query_row(
                "SELECT 1 FROM bank_connections WHERE id = ?1 AND deleted_ms IS NULL",
                [connection_id],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        let store_key = format!("web.portal_store.{connection_id}");
        let stored = Self::setting_inner(&tx, &store_key)?;
        if let Some(store) = stored
            .as_deref()
            .filter(|s| uuid::Uuid::parse_str(s).is_ok())
        {
            if alive {
                tx.commit()?;
                return Ok(Some(store.to_string()));
            }
            Self::add_portal_store_removal(&tx, store)?;
            Self::set_setting_inner(&tx, &store_key, "")?;
            tx.commit()?;
            return Ok(None);
        }
        if !alive {
            if stored.is_some() {
                Self::set_setting_inner(&tx, &store_key, "")?;
            }
            tx.commit()?;
            return Ok(None);
        }
        Self::set_setting_inner(&tx, &store_key, &candidate)?;
        tx.commit()?;
        Ok(Some(candidate))
    }

    /// Confirms that portal login `connection_id` still exists and its browser store
    /// mapping still names `store_id` (#3001). Otherwise `store_id` is queued for
    /// removal and a mapping that still names it is cleared. Liveness and mapping live
    /// in one transaction, so a restored login's new mapping is never retired by an
    /// older allocator.
    pub fn confirm_portal_store(
        &self,
        connection_id: i64,
        store_id: String,
    ) -> Result<bool, CoreError> {
        let db = self.db()?;
        let tx = db.unchecked_transaction()?;
        let alive: bool = tx
            .query_row(
                "SELECT 1 FROM bank_connections WHERE id = ?1 AND deleted_ms IS NULL",
                [connection_id],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        let store_key = format!("web.portal_store.{connection_id}");
        let current = Self::setting_inner(&tx, &store_key)?;
        if alive && current.as_deref() == Some(store_id.as_str()) {
            tx.commit()?;
            return Ok(true);
        }
        if !alive {
            if let Some(current_store) = current.as_deref() {
                Self::add_portal_store_removal(&tx, current_store)?;
            }
            if current.is_some() {
                Self::set_setting_inner(&tx, &store_key, "")?;
            }
        }
        Self::add_portal_store_removal(&tx, &store_id)?;
        tx.commit()?;
        Ok(false)
    }

    /// Connector key of a bank login (`fints:<BLZ>`,
    /// `enablebanking:<country>:<bank>`, `comdirect`, …) – what the banking
    /// policy's connector IDs are matched against.
    pub fn connection_key(&self, connection_id: i64) -> Result<String, CoreError> {
        let db = self.db()?;
        db.query_row(
            "SELECT connector FROM bank_connections WHERE id = ?1",
            [connection_id],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(|| CoreError::NotFound {
            what: trf("Bankverbindung {0}", &[&connection_id]),
        })
    }

    /// Adds a bank login. Credentials (PIN/password) are *not* stored here;
    /// they are passed to `begin_sync` each time.
    /// Legt einen Bankzugang mit Bankleitzahl an. Der Schlüssel ist dann `fints:<blz>`
    /// statt nur `fints`, so wie ihn der MoneyMoney-Import und RAH10 schon schreiben
    /// (`add_bank_connection_keyed`): zwei Banken mit demselben Anmeldenamen bleiben damit
    /// zwei Zugänge, und `begin_sync` findet über `ConnectorKind::fints_blz` die FinTS-URL
    /// des richtigen Instituts. Eine leere [bank_code] verhält sich wie
    /// [add_bank_connection].
    pub fn add_bank_connection_with_bank_code(
        &self,
        connector: ConnectorKind,
        bank_code: String,
        display_name: String,
        login_name: String,
    ) -> Result<i64, CoreError> {
        // A DAB access uses its own connector key and catalog bank code, not
        // the generic FinTS key (the same BLZ also belongs to Consorsbank).
        if connector == ConnectorKind::Dab {
            return self.add_bank_connection(connector, display_name, login_name);
        }
        if !crate::demo::is_magic_demo_login(&login_name) {
            crate::banking_gate::check_connector(connector.as_str())?;
        }
        let code = bank_code.trim().to_string();
        let (key, code) = if code.is_empty() {
            (connector.as_str().to_string(), None)
        } else {
            (format!("fints:{code}"), Some(code))
        };
        let db = self.db()?;
        let tx = db.unchecked_transaction()?;
        let (id, created) = Self::add_bank_connection_keyed(
            &tx,
            connector,
            &key,
            code.as_deref(),
            display_name,
            login_name,
        )?;
        if created {
            crate::connectors::history::request_default(&tx, id)?;
        }
        tx.commit()?;
        Ok(id)
    }

    pub fn add_bank_connection(
        &self,
        connector: ConnectorKind,
        display_name: String,
        login_name: String,
    ) -> Result<i64, CoreError> {
        if !crate::demo::is_magic_demo_login(&login_name) {
            crate::banking_gate::check_connector(connector.as_str())?;
        }
        let db = self.db()?;
        // The DAB login name is a display label, not a bank principal. A new
        // access must not silently open another live access with that label.
        let tx = db.unchecked_transaction()?;
        let dab_browser =
            connector == ConnectorKind::Dab && !crate::demo::is_magic_demo_login(&login_name);
        if dab_browser {
            crate::connectors::dab::check_access_label(&tx, &login_name, None)?;
        }
        // Other connectors and simulated DAB logins keep the normal history request.
        let (id, created) =
            Self::add_bank_connection_inner(&tx, connector, display_name, login_name)?;
        if created && !dab_browser {
            crate::connectors::history::request_default(&tx, id)?;
        }
        tx.commit()?;
        Ok(id)
    }

    /// Adds a login at any FinTS 3.0 PIN/TAN bank and stores the bank's URL
    /// (`fints.url.<blz>`). `blz` must be 8 digits, `url` an https URL.
    /// `tan_medium` is optional (stored as `fints.tan_medium.<connection id>`).
    pub fn add_fints_connection(
        &self,
        blz: String,
        url: String,
        display_name: String,
        login_name: String,
        tan_medium: String,
    ) -> Result<i64, CoreError> {
        let blz = blz.trim().to_string();
        let url = url.trim().to_string();
        if ConnectorKind::fints_blz(&ConnectorKind::fints_key(&blz)).is_none() {
            return Err(CoreError::invalid(tr(
                "Die BLZ muss aus genau 8 Ziffern bestehen.",
            )));
        }
        if !crate::connectors::fints_presets::is_valid_fints_url(&url) {
            return Err(CoreError::invalid(tr(
                "Die FinTS-URL muss mit https:// beginnen.",
            )));
        }
        let key = ConnectorKind::fints_key(&blz);
        if !crate::demo::is_magic_demo_login(&login_name) {
            crate::banking_gate::check_connector(&key)?;
        }
        let db = self.db()?;
        let tx = db.unchecked_transaction()?;
        let (id, created) = Self::add_bank_connection_keyed(
            &tx,
            ConnectorKind::FinTsGeneric,
            &key,
            Some(&blz),
            display_name,
            login_name,
        )?;
        if created {
            crate::connectors::history::request_default(&tx, id)?;
        }
        tx.execute(
            "INSERT INTO settings(key, value, is_secret) VALUES (?1, ?2, 0)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![format!("fints.url.{blz}"), url],
        )?;
        // Optional TAN medium name (HKTAN), e.g. Postbank BestSign "SO:Gerät".
        let tan_medium = tan_medium.trim();
        if !tan_medium.is_empty() {
            tx.execute(
                "INSERT INTO settings(key, value, is_secret) VALUES (?1, ?2, 0)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![format!("fints.tan_medium.{id}"), tan_medium],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    /// Adds a login at a bank reached through Enable Banking (PSD2). `aspsp`
    /// is the Enable Banking bank name, `country` its ISO alpha-2 code.
    /// `login_name` is only a label (defaults to the bank name).
    pub fn add_enable_banking_connection(
        &self,
        aspsp: String,
        country: String,
        display_name: String,
        login_name: String,
    ) -> Result<i64, CoreError> {
        let aspsp = aspsp.trim().to_string();
        let country = country.trim().to_uppercase();
        let key = ConnectorKind::enable_banking_key(&country, &aspsp);
        if aspsp.is_empty() || ConnectorKind::enable_banking_target(&key).is_none() {
            return Err(CoreError::invalid(tr("Bank oder Ländercode ungültig.")));
        }
        if !crate::demo::is_magic_demo_login(&login_name) {
            crate::banking_gate::check_connector(&key)?;
        }
        let login = if login_name.trim().is_empty() {
            aspsp.clone()
        } else {
            login_name
        };
        let display = if display_name.trim().is_empty() {
            aspsp.clone()
        } else {
            display_name
        };
        let db = self.db()?;
        let tx = db.unchecked_transaction()?;
        let (id, created) = Self::add_bank_connection_keyed(
            &tx,
            ConnectorKind::EnableBanking,
            &key,
            None,
            display,
            login,
        )?;
        if created {
            crate::connectors::history::request_default(&tx, id)?;
        }
        tx.commit()?;
        Ok(id)
    }

    pub fn delete_bank_connection(&self, connection_id: i64) -> Result<(), CoreError> {
        let db = self.db()?;
        let tx = db.unchecked_transaction()?;
        Self::purge_connection(&tx, connection_id)?;
        tx.commit()?;
        // Clear the queue under the same vault lock as deletion. A revived
        // connection may reuse the ID but cannot queue a capture until we unlock.
        self.pending_account_fetches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&connection_id);
        Ok(())
    }

    /// Deletes one account with its bookings, documents and holdings. When it was the last
    /// account of its connection, the connection and its stored secrets (PIN, session) go too.
    /// Only archived accounts can be deleted (`set_account_archived` first).
    pub fn delete_account(&self, account_id: i64) -> Result<(), CoreError> {
        let db = self.db()?;
        let tx = db.unchecked_transaction()?;
        let Some((conn, archived)) = tx
            .query_row(
                "SELECT connection_id, archived_unix IS NOT NULL FROM accounts WHERE id = ?1 AND deleted_ms IS NULL",
                [account_id],
                |r| Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, bool>(1)?)),
            )
            .optional()?
        else {
            return Err(CoreError::NotFound {
                what: trf("Konto {0}", &[&account_id]),
            });
        };
        if !archived {
            return Err(CoreError::invalid(tr(
                "Nur archivierte Konten können gelöscht werden. Bitte das Konto zuerst archivieren.",
            )));
        }
        Self::delete_account_rows(&tx, account_id)?;
        // linked loan payments of this account are gone with it
        crate::loans::refresh_all(&tx)?;
        if let Some(c) = conn {
            let left: i64 = tx.query_row(
                "SELECT count(*) FROM accounts WHERE connection_id = ?1 AND deleted_ms IS NULL",
                [c],
                |r| r.get(0),
            )?;
            if left == 0 {
                Self::purge_connection(&tx, c)?;
            } else {
                crate::connectors::account_selection::account_deleted(&tx, c, account_id)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    // ---------------------------------------------------------------- holdings

    pub fn list_holdings(&self, account_id: i64) -> Result<Vec<Holding>, CoreError> {
        holdings_from_db(&*self.db()?, account_id)
    }

    /// Securities transactions of a depot (#314), newest first.
    pub fn list_security_transactions(
        &self,
        account_id: i64,
    ) -> Result<Vec<SecurityTransaction>, CoreError> {
        let db = self.db()?;
        crate::security_transactions::list(&db, account_id)
    }

    /// Activities the bank's PDF statements of a depot state and the user has not decided on
    /// (#2250), newest first. Empty for banks whose statements are not read.
    pub fn list_security_drafts(&self, account_id: i64) -> Result<Vec<SecurityDraft>, CoreError> {
        depot_documents::drafts(&*self.db()?, account_id)
    }

    /// The stored document each activity approved from a draft was read from: activity id to
    /// document id. No entry once the document is deleted.
    pub fn security_activity_documents(
        &self,
        account_id: i64,
    ) -> Result<HashMap<i64, i64>, CoreError> {
        depot_documents::sources(&*self.db()?, account_id)
    }

    /// Makes the drafts read from `document_ids` activities of the depot. Returns the
    /// `external_id`s of the new activities: another device may have decided on some meanwhile.
    pub fn approve_security_drafts(
        &self,
        account_id: i64,
        document_ids: Vec<i64>,
    ) -> Result<Vec<String>, CoreError> {
        self.decide_security_drafts(account_id, &document_ids, true)
    }

    /// Puts the drafts read from `document_ids` aside; "Dokumente neu einsortieren" brings them
    /// back. Returns how many.
    pub fn reject_security_drafts(
        &self,
        account_id: i64,
        document_ids: Vec<i64>,
    ) -> Result<u32, CoreError> {
        let rejected = self.decide_security_drafts(account_id, &document_ids, false)?;
        Ok(rejected.len() as u32)
    }

    /// Takes back `approve_security_drafts`: the activities `external_ids` go and their
    /// drafts are open again, unless the document was deleted meanwhile.
    /// Returns how many.
    pub fn undo_security_draft_approval(
        &self,
        account_id: i64,
        external_ids: Vec<String>,
    ) -> Result<u32, CoreError> {
        let db = self.db()?;
        let tx = db.unchecked_transaction()?;
        let n = depot_documents::undo_approval(&tx, account_id, &external_ids)?;
        tx.commit()?;
        Ok(n)
    }

    /// Stores a statement (PDF) the user picked for a depot and reads it at once.
    pub fn import_depot_statement(
        &self,
        account_id: i64,
        file_name: String,
        bytes: Vec<u8>,
    ) -> Result<StatementImport, CoreError> {
        let db = self.db()?;
        let tx = db.unchecked_transaction()?;
        let result = depot_documents::import(&tx, account_id, &file_name, &bytes)?;
        tx.commit()?;
        Ok(result)
    }

    // ---------------------------------------------------------------- accounts

    pub fn list_accounts(&self) -> Result<Vec<Account>, CoreError> {
        let db = self.db()?;
        Self::list_accounts_locked(&db)
    }
}

impl Vault {
    fn decide_security_drafts(
        &self,
        account_id: i64,
        document_ids: &[i64],
        approve: bool,
    ) -> Result<Vec<String>, CoreError> {
        let db = self.db()?;
        let tx = db.unchecked_transaction()?;
        let decided = depot_documents::decide(&tx, account_id, document_ids, approve)?;
        tx.commit()?;
        Ok(decided)
    }

    pub(crate) fn list_accounts_locked(
        db: &rusqlite::Connection,
    ) -> Result<Vec<Account>, CoreError> {
        // Sachwerte (#87): a stored value from an earlier day is recomputed first
        crate::assets::refresh_balances_if_stale(db)?;
        let mut stmt = db.prepare(&format!(
            "SELECT a.id, a.connection_id, c.connector, a.group_id, a.name, a.bank_name, a.owner, a.iban, a.account_number,
                    a.currency, a.kind, a.balance_cents, a.balance_date, a.sf_symbol, a.sort_order,
                    (SELECT count(*) FROM transactions t WHERE t.account_id = a.id AND t.deleted_ms IS NULL),
                    -- uncategorised, split-aware (`planning::entry_sql`)
                    {uncategorised},
                    (SELECT count(*) FROM transactions t WHERE t.account_id = a.id AND t.checked = 0 AND t.deleted_ms IS NULL),
                    a.initial_balance_cents, g.uuid, {in_total},
                    a.color_hex, IFNULL(c.connector, ''), IFNULL(c.bank_code, ''), IFNULL(c.login_name, ''), a.external_ref,
                    a.archived_unix, a.access_revoked,
                    o.opening_cents, IFNULL(o.opening_date, ''), {derived}, a.note, a.include_in_total, a.bank_label, a.last_fetch_unix, a.credit_limit_cents,
                    CASE WHEN c.connector IN ('advanzia', 'advanzia:gebuhrenfrei') AND a.kind = 'credit_card' THEN
                        CASE WHEN EXISTS (
                            SELECT 1 FROM settings s
                            WHERE s.key = 'advanzia.credit_observation.' || a.id
                              AND s.value = a.external_ref || '/' || a.balance_date || '/' ||
                                            a.credit_limit_cents || '/' || a.available_credit_cents
                        ) THEN a.available_credit_cents END
                    ELSE a.available_credit_cents END,
                    IFNULL(a.iban, '') = '' OR a.iban_ms > 0, {in_history}, a.symbol_ms > 0,
                    {REPORTED_CARD_ZERO}
             FROM accounts a LEFT JOIN bank_connections c ON c.id = a.connection_id
             LEFT JOIN user_groups g ON g.uuid = a.user_group_uuid AND g.deleted_ms IS NULL
             LEFT JOIN opening_balances o ON o.account_id = a.id
             WHERE a.deleted_ms IS NULL
             ORDER BY a.sort_order, a.id",
            derived = crate::opening_balance::DERIVED_SQL,
            in_total = IN_TOTAL_SQL,
            in_history = IN_HISTORY_SQL,
            uncategorised = crate::planning::entry_sql::uncategorised_count(
                "t.account_id = a.id AND t.deleted_ms IS NULL",
            )
        ))?;
        let mut color_hashes: HashMap<i64, u64> = HashMap::new();
        let rows = stmt.query_map([], |r| {
            let account = Account {
                id: r.get(0)?,
                connection_id: r.get(1)?,
                connector: r
                    .get::<_, Option<String>>(2)?
                    .and_then(|s| ConnectorKind::from_str(&s)),
                group_id: r.get(3)?,
                name: r.get(4)?,
                bank_name: r.get(5)?,
                owner: r.get(6)?,
                iban: r.get(7)?,
                iban_editable: r.get(37)?,
                account_number: r.get(8)?,
                currency: r.get(9)?,
                kind: AccountKind::from_str(&r.get::<_, String>(10)?),
                balance_cents: r.get(11)?,
                balance_date: r.get(12)?,
                sf_symbol: r.get(13)?,
                // "Standardsymbol" is a choice too (it syncs), but not one of its own
                custom_symbol: r.get::<_, bool>(39)?
                    && r.get::<_, String>(13)?
                        != AccountKind::from_str(&r.get::<_, String>(10)?).sf_symbol(),
                sort_order: r.get(14)?,
                transaction_count: r.get::<_, i64>(15)? as u32,
                uncategorized_count: r.get::<_, i64>(16)? as u32,
                new_count: r.get::<_, i64>(17)? as u32,
                initial_balance_cents: r
                    .get::<_, Option<i64>>(18)?
                    .map(i64::abs)
                    .filter(|c| *c > 0),
                user_group_uuid: r.get(19)?,
                include_in_total: r.get(32)?,
                credit_limit_cents: r.get::<_, Option<i64>>(35)?.filter(|c| *c > 0),
                available_credit_cents: r.get(36)?,
                in_total: r.get(20)?,
                in_history: r.get(38)?,
                // filled in below for accounts without a chosen colour
                color_hex: match r.get::<_, Option<String>>(21)? {
                    Some(c) => c,
                    None => {
                        color_hashes.insert(
                            r.get(0)?,
                            crate::user_groups::account_color_hash(
                                &r.get::<_, String>(22)?,
                                &r.get::<_, String>(23)?,
                                &r.get::<_, String>(24)?,
                                &r.get::<_, String>(25)?,
                            ),
                        );
                        String::new()
                    }
                },
                archived_unix: r.get(26)?,
                access_revoked: r.get::<_, i64>(27)? != 0,
                opening_balance_cents: r.get(28)?,
                opening_balance_date: r.get(29)?,
                balance_derived: r.get(30)?,
                note: r.get(31)?,
                bank_label: r.get(33)?,
                last_fetch_unix: r.get(34)?,
            };
            Ok((account, r.get::<_, bool>(40)?))
        })?;
        let mut accounts = Vec::new();
        for row in rows {
            let (mut a, reported_zero) = row?;
            if a.balance_cents == 0
                && !reported_zero
                && derives_open_card_balance(&a)
                && let Some(open) = crate::connectors::card_open_balance(db, a.id)?
            {
                a.balance_cents = open;
            }
            accounts.push(a);
        }
        // a subgroup of an excluded group is excluded too
        let excluded = crate::user_groups::excluded_from_total(db)?;
        if !excluded.is_empty() {
            for a in accounts.iter_mut() {
                if a.user_group_uuid
                    .as_ref()
                    .is_some_and(|u| excluded.contains(u))
                {
                    a.in_total = false;
                    a.in_history = false;
                }
            }
        }
        crate::user_groups::assign_default_colors(&mut accounts, &color_hashes);
        Ok(accounts)
    }
}

/// A credit card whose unconfirmed zero is shown as its open amount (`list_accounts`).
fn derives_open_card_balance(a: &Account) -> bool {
    a.kind == AccountKind::CreditCard
        // Advanzia imports require a checked bank balance, including genuine zero;
        // AirPlus reports the used limit, a read 0 is a genuine 0 (#1143).
        && !matches!(a.connector, Some(ConnectorKind::Advanzia | ConnectorKind::AirPlus))
        // So does the Commerzbank card portal; without a date the limit was never read.
        && !(a.connector == Some(ConnectorKind::CommerzbankCards) && !a.balance_date.is_empty())
        // The Visa importer derives a booked-only sum, even when it is zero.
        && !(a.connector == Some(ConnectorKind::AmazonVisa) && a.balance_derived)
        && a.transaction_count > 0
        && !(a.balance_derived && a.opening_balance_cents.is_some())
}

/// The balance of an account with a balance from the bank at the end of `today`: where
/// `balance_history` (and historical wealth snapshots) start their walk back.
/// - A bank balance is as of its date: the booked bookings after it, up to today, move it.
///   Holds it has in it already (#4439) leave it again if they are dated after today.
/// - A card with an unconfirmed zero shows its open amount (`list_accounts`), which is the sum of
///   its bookings: none is added again, and those dated after today are left out.
pub(crate) fn bank_balance_today(
    db: &rusqlite::Connection,
    a: &Account,
    today: &str,
) -> Result<i64, CoreError> {
    if derives_open_card_balance(a) {
        let unconfirmed_zero: bool = db.query_row(
            &format!("SELECT a.balance_cents = 0 AND NOT {REPORTED_CARD_ZERO} FROM accounts a WHERE a.id = ?1"),
            [a.id],
            |r| r.get(0),
        )?;
        if unconfirmed_zero {
            return Ok(
                crate::connectors::card_open_balance_until(db, a.id, Some(today))?.unwrap_or(0),
            );
        }
    }
    Ok(
        a.balance_cents + super::balances::booked_between(db, a.id, &a.balance_date, Some(today))?
            - super::balances::holds_in_balance_after(db, a.id, today)?,
    )
}

#[uniffi::export]
impl Vault {
    /// Sidebar data: groups with their accounts and summed balances.
    pub fn list_account_groups(&self) -> Result<Vec<AccountGroup>, CoreError> {
        let accounts = self.list_accounts()?;
        let db = self.db()?;
        let mut stmt = db.prepare(
            "SELECT id, name, sf_symbol, sort_order, builtin_role FROM account_groups ORDER BY sort_order, id",
        )?;
        let groups = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i32>(3)?,
                    r.get::<_, Option<String>>(4)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(groups
            .into_iter()
            .map(|(id, name, sym, order, role)| {
                let accs: Vec<Account> = accounts
                    .iter()
                    .filter(|a| a.group_id == id)
                    .cloned()
                    .collect();
                // Archived and switched-out accounts stay listed but don't
                // count (GiroCrab/GiroCrab#208, #337); `in_total` is the
                // effective flag (own switch, group, archiving). Order
                // accounts (Bestellkonten) are evidence accounts: their
                // balance is the evidence value, so the kind section sums it
                // even while the overall money totals keep them out (#337).
                let balance = accs
                    .iter()
                    .filter(|a| {
                        a.currency == "EUR"
                            && (a.in_total
                                || (a.kind == AccountKind::Order && a.archived_unix.is_none()))
                    })
                    .map(|a| a.balance_cents)
                    .sum();
                AccountGroup {
                    id,
                    name: role_name(&name, role.as_deref()),
                    sf_symbol: sym,
                    sort_order: order,
                    balance_cents: balance,
                    accounts: accs,
                }
            })
            .filter(|g| !g.accounts.is_empty())
            .collect())
    }

    /// End-of-day balances for the last `days` days (oldest first). Empty
    /// `account_ids` = aggregate over all `in_history` EUR accounts (with archive-day
    /// cutoff, #2781). Non-empty `account_ids` = raw balances of those accounts without
    /// archive cutoff (single-account detail and combined print/export statements; use
    /// [`Self::balance_history_aggregate`] for group/overview charts). Computed
    /// backwards from the current balance, so it is exact in cents. `days == 0` = the
    /// whole history: from the day before the oldest booking of the chosen accounts (#2685).
    pub fn balance_history(
        &self,
        account_ids: Vec<i64>,
        days: u32,
    ) -> Result<Vec<DailyBalance>, CoreError> {
        let aggregate = account_ids.is_empty();
        self.balance_history_inner(account_ids, days, aggregate)
    }

    /// Aggregate variant of [`Self::balance_history`]: always applies the archive-day
    /// cutoff (`BeforeArchiveDay`) even when a group or overview contains only one
    /// remaining archived account (#2781).
    pub fn balance_history_aggregate(
        &self,
        account_ids: Vec<i64>,
        days: u32,
    ) -> Result<Vec<DailyBalance>, CoreError> {
        self.balance_history_inner(account_ids, days, true)
    }

    /// The unchanged booked history plus the same-day issuer observations and their actual
    /// contributions, captured under the same lock for a display-only card projection.
    pub fn balance_history_with_visa(
        &self,
        account_ids: Vec<i64>,
        days: u32,
        aggregate: bool,
    ) -> Result<BalanceHistoryWithVisa, CoreError> {
        let aggregate = aggregate || account_ids.is_empty();
        Self::balance_history_with_visa_locked(&*self.db()?, account_ids, days, aggregate, true)
    }

    /// Value history of securities depots for the last `days` days, from the first day any of
    /// them has a value. `account_ids` empty = all depots counted in the total (including
    /// archived depots up to the day before their archive date, #2781). Each day says how many
    /// of the depots active on that day were covered (see [`crate::models::DepotValuePoint`]);
    /// a depot's first value starts a new coverage, so the chart can break the line there. Empty
    /// when no depot has a value.
    pub fn depot_value_history(
        &self,
        account_ids: Vec<i64>,
        days: u32,
    ) -> Result<Vec<DepotValuePoint>, CoreError> {
        let aggregate = account_ids.len() != 1;
        self.depot_value_history_inner(account_ids, days, aggregate)
    }

    /// Aggregate variant of [`Self::depot_value_history`]: always applies the aggregate
    /// `BeforeArchiveDay` cutoff and omits `0/N` gap days even when only one archived
    /// depot remains (#2781).
    pub fn depot_value_history_aggregate(
        &self,
        account_ids: Vec<i64>,
        days: u32,
    ) -> Result<Vec<DepotValuePoint>, CoreError> {
        self.depot_value_history_inner(account_ids, days, true)
    }
}

// Outside the exported block: UniFFI exports every method of an exported impl, also a private
// one, and these take the raw `aggregate` flag.
impl Vault {
    /// Credit availability is device-local, unlike last_fetch_unix. Record its own
    /// day in the existing local settings table, without a schema step.
    pub(crate) fn visa_credit_observation_key(account_id: i64) -> String {
        format!("amazon_visa.credit_observation_date.{account_id}")
    }

    fn balance_history_inner(
        &self,
        account_ids: Vec<i64>,
        days: u32,
        aggregate: bool,
    ) -> Result<Vec<DailyBalance>, CoreError> {
        Self::balance_history_locked(&*self.db()?, account_ids, days, aggregate)
    }

    /// [`Self::balance_history`] under a lock the caller holds (one snapshot with other reads).
    pub(crate) fn balance_history_locked(
        db: &rusqlite::Connection,
        account_ids: Vec<i64>,
        days: u32,
        aggregate: bool,
    ) -> Result<Vec<DailyBalance>, CoreError> {
        Ok(Self::balance_history_with_visa_locked(db, account_ids, days, aggregate, false)?.points)
    }

    fn balance_history_with_visa_locked(
        db: &rusqlite::Connection,
        account_ids: Vec<i64>,
        days: u32,
        aggregate: bool,
        collect_visa: bool,
    ) -> Result<BalanceHistoryWithVisa, CoreError> {
        let accounts = Self::list_accounts_locked(db)?;
        Self::balance_history_of(
            db,
            &accounts,
            "EUR",
            account_ids,
            days,
            aggregate,
            collect_visa,
        )
    }

    /// [`Self::balance_history_with_visa_locked`] over an account list the caller already loaded
    /// under the same lock (`Vault::wealth_history` reads several series from one list). `currency`
    /// is the one an aggregate sums (a single account is shown in its own).
    pub(crate) fn balance_history_of(
        db: &rusqlite::Connection,
        accounts: &[Account],
        currency: &str,
        account_ids: Vec<i64>,
        days: u32,
        aggregate: bool,
        collect_visa: bool,
    ) -> Result<BalanceHistoryWithVisa, CoreError> {
        let single_account = account_ids.len() == 1;
        let chosen: Vec<&Account> = accounts
            .iter()
            .filter(|a| {
                (single_account || a.currency == currency)
                    && if account_ids.is_empty() {
                        a.in_history
                    } else {
                        account_ids.contains(&a.id)
                    }
            })
            .collect();
        let ids: Vec<i64> = chosen.iter().map(|a| a.id).collect();
        let active_account_ids = if collect_visa {
            chosen
                .iter()
                .filter(|a| a.archived_unix.is_none())
                .map(|a| a.id)
                .collect()
        } else {
            Vec::new()
        };
        let mut contributions = Vec::new();
        // Manual loans (#3016) have no bookings of their own (their rates stay bookings of the
        // paying account): their course comes from the anchor and the linked rates, not from a
        // walk back from today's balance.
        let manual_loans: Vec<(i64, String)> = {
            let mut loans = Vec::new();
            for a in chosen.iter().filter(|a| a.kind == AccountKind::Loan) {
                if let Some(anchor) = crate::loans::manual_loan_anchor(db, a.id)? {
                    loans.push((a.id, anchor));
                }
            }
            loans
        };
        // The first day a manual loan is known (its anchor): the coverage of other accounts must
        // not cut its course off.
        let loan_known_from: Option<String> = manual_loans.iter().map(|l| l.1.clone()).min();
        let today = crate::dates::today();
        let days = if days == 0 {
            Self::whole_history_days(db, &ids, &manual_loans, today)?
        } else {
            days
        };
        let start = today - crate::dates::days(days as i64 - 1);
        let apply_archive_cutoff = aggregate;
        // Securities depots with a valuation history (`depot_values`) take their course from it;
        // the walk back over bookings is only for the other accounts, so nothing counts twice.
        let depot_cutoff = if apply_archive_cutoff {
            crate::depot_values::ArchiveCutoff::BeforeArchiveDay
        } else {
            crate::depot_values::ArchiveCutoff::None
        };
        let depot_series = crate::depot_values::series(db, &ids, start, today, true, depot_cutoff)?;
        // a crypto holding (#1836) has no bookings: its course is its value history only, and
        // without one its balance (maybe a partial sum) is no value of the days before
        // A securities depot without bookings has nothing to walk back over either: its course is
        // its value history only, also when `series` took no point from it (a reported balance
        // dated on or after the archive day is no value of the days before, #2781).
        let (crypto, tangible, bookless): (Vec<i64>, Vec<i64>, Vec<i64>) = {
            let mut crypto = Vec::new();
            let mut bookless = Vec::new();
            for id in &ids {
                if crate::crypto::is_crypto(db, *id)? {
                    crypto.push(*id);
                } else if crate::depot_values::depot_row(db, *id)?.is_some()
                    && !crate::depot_values::has_bookings(db, *id)?
                {
                    bookless.push(*id);
                }
            }
            let tangible = crate::assets::tangible_account_ids(db)?;
            (crypto, tangible, bookless)
        };
        let book_ids: Vec<i64> = ids
            .iter()
            .copied()
            .filter(|id| {
                !crypto.contains(id)
                    && !tangible.contains(id)
                    && !bookless.contains(id)
                    && manual_loans.iter().all(|l| l.0 != *id)
                    && depot_series
                        .as_ref()
                        .is_none_or(|s| s.firsts.iter().all(|f| f.0 != *id))
            })
            .collect();
        let mut active_book = Vec::new();
        let mut cutoff_book = Vec::new();
        for a in chosen.iter().copied().filter(|a| book_ids.contains(&a.id)) {
            if !apply_archive_cutoff {
                active_book.push(a);
                continue;
            }
            match crate::dates::archive_last_day(a.archived_unix, today) {
                Some(last) if last < start => {}
                Some(last) => cutoff_book.push((a, last)),
                None => active_book.push(a),
            }
        }
        let active_book_ids: Vec<i64> = active_book.iter().map(|a| a.id).collect();
        let mut balance: i64 = active_book.iter().map(|a| a.balance_cents).sum();
        let from = crate::dates::iso(start);
        let per_day = {
            // The walk starts today: a booking dated later is no part of today's value. A bank
            // balance is moved up to today only; a computed one holds all its bookings, so the
            // later ones are taken off.
            let today_iso = crate::dates::iso(today);
            let mut add_visa_contribution = |a: &Account, contribution_cents| -> CoreResult<()> {
                if collect_visa
                    && a.kind == AccountKind::CreditCard
                    && a.connector == Some(ConnectorKind::AmazonVisa)
                    && a.archived_unix.is_none()
                    && let (Some(limit), Some(available)) =
                        (a.credit_limit_cents, a.available_credit_cents)
                    && let Some(used_cents) = limit.checked_sub(available)
                {
                    // A derived balance can have the date of a local or future booking.
                    // Neither that date nor a synced login timestamp proves a fresh issuer read.
                    let fresh = if a.balance_derived {
                        Self::setting_inner(db, &Self::visa_credit_observation_key(a.id))?
                            .as_deref()
                            == Some(today_iso.as_str())
                    } else {
                        a.balance_date == today_iso
                    };
                    if fresh {
                        contributions.push(VisaHistoryContribution {
                            account_id: a.id,
                            booked_cents: a.balance_cents,
                            contribution_cents,
                            used_cents,
                        });
                    }
                }
                Ok(())
            };
            let mut derived = Vec::new();
            for a in &active_book {
                if a.balance_derived {
                    // `list_accounts_locked` may have replaced a stored 0 on a derived card
                    // without an opening balance by its post-settlement open amount; undo that
                    // so subtracting future bookings starts from the additive stored balance.
                    if derives_open_card_balance(a) {
                        let stored: i64 = db.query_row(
                            "SELECT balance_cents FROM accounts WHERE id = ?1",
                            [a.id],
                            |r| r.get(0),
                        )?;
                        balance += stored - a.balance_cents;
                    }
                    derived.push(a.id);
                } else {
                    let contribution_cents = bank_balance_today(db, a, &today_iso)?;
                    balance += contribution_cents - a.balance_cents;
                    add_visa_contribution(a, contribution_cents)?;
                }
            }
            let future = super::balances::sum_counted_per_account(db, &derived, &today_iso, None)?;
            balance -= future.values().sum::<i64>();
            if collect_visa {
                // A derived Visa balance is the additive booked sum, never the special
                // unconfirmed-zero open-card fallback. Its date may be a future booking.
                // Reuse the same future amounts and opening-date cutoff as the history point.
                for a in active_book.iter().filter(|a| a.balance_derived) {
                    let future_opening = if a.opening_balance_date.as_str() > today_iso.as_str() {
                        a.opening_balance_cents.unwrap_or(0)
                    } else {
                        0
                    };
                    if let Some(contribution_cents) = a
                        .balance_cents
                        .checked_sub(future.get(&a.id).copied().unwrap_or(0))
                        .and_then(|cents| cents.checked_sub(future_opening))
                    {
                        add_visa_contribution(a, contribution_cents)?;
                    }
                }
            }
            super::balances::booked_per_day(db, &active_book_ids, &from, None)?
        };
        // Sachwerte (#87): no bookings, their value moves with prices – excluded from `book_ids`
        // above and added directly from their daily valuation (which cuts off in aggregates).
        let valuation = if ids.is_empty() {
            None
        } else {
            crate::assets::value_series(db, &ids, start, today, apply_archive_cutoff)?
        };
        let mut out = Vec::with_capacity(days as usize);
        let mut day = today;
        while day >= start {
            let key = crate::dates::iso(day);
            out.push(DailyBalance {
                date: key.clone(),
                balance_cents: balance,
            });
            balance -= per_day.get(&key).copied().unwrap_or(0);
            let Ok(prev) = day.yesterday() else { break };
            day = prev;
        }
        out.reverse();
        // Manual loans (#3016): each day's remaining debt from the anchor and the rates linked
        // up to that day; in aggregates only up to the day before their archive day. A chart of
        // manual loans alone starts on the first anchor day (no value is known before it).
        if !manual_loans.is_empty() {
            let dates: Vec<String> = out.iter().map(|p| p.date.clone()).collect();
            for a in chosen
                .iter()
                .filter(|a| manual_loans.iter().any(|l| l.0 == a.id))
            {
                let last = if apply_archive_cutoff {
                    crate::dates::archive_last_day(a.archived_unix, today).map(crate::dates::iso)
                } else {
                    None
                };
                let values = crate::loans::manual_loan_balances(db, a.id, &dates)?;
                for (p, v) in out.iter_mut().zip(values) {
                    if last.as_deref().is_none_or(|l| p.date.as_str() <= l) {
                        p.balance_cents += v;
                    }
                }
            }
            if let Some(first) = manual_loans.iter().map(|l| l.1.as_str()).min()
                && active_book.is_empty()
                && cutoff_book.is_empty()
                && depot_series.is_none()
                && crypto.is_empty()
                && valuation.is_none()
            {
                out.retain(|p| p.date.as_str() >= first);
            }
        }
        // Archived accounts (#2781) run from the day before their archive day back: their balance
        // today is worked out as for the others, only the bookings up to today after their last
        // day are taken off to get the balance on that day.
        if !cutoff_book.is_empty() {
            let today_iso = crate::dates::iso(today);
            for (a, last_day) in &cutoff_book {
                let mut b = if a.balance_derived {
                    let mut base = a.balance_cents;
                    if derives_open_card_balance(a) {
                        let stored: i64 = db.query_row(
                            "SELECT balance_cents FROM accounts WHERE id = ?1",
                            [a.id],
                            |r| r.get(0),
                        )?;
                        base = stored;
                    }
                    base - super::balances::sum_counted_per_account(db, &[a.id], &today_iso, None)?
                        .values()
                        .sum::<i64>()
                } else {
                    bank_balance_today(db, a, &today_iso)?
                };
                let per_day_a = super::balances::booked_per_day(db, &[a.id], &from, None)?;
                let last_iso = crate::dates::iso(*last_day);
                let after_last: i64 = per_day_a
                    .iter()
                    .filter(|(d, _)| {
                        d.as_str() > last_iso.as_str() && d.as_str() <= today_iso.as_str()
                    })
                    .map(|(_, v)| *v)
                    .sum();
                b -= after_last;
                let last_idx = crate::dates::days_between(start, *last_day) as usize;
                for i in (0..=last_idx).rev() {
                    out[i].balance_cents += b;
                    b -= per_day_a.get(&out[i].date).copied().unwrap_or(0);
                }
            }
        }
        // A computed balance is unknown before its opening date (as in the list's running
        // balance, #577): there the walk stands at the opening amount, which is taken out of
        // the sum. A history of such accounts only starts on the first day one of them is known.
        let mut known_from: Option<&str> = None;
        let walked = active_book.iter().map(|a| (*a, None)).chain(
            cutoff_book
                .iter()
                .map(|(a, last)| (*a, Some(crate::dates::iso(*last)))),
        );
        for (a, last_iso) in walked {
            let opening = match a.opening_balance_cents {
                Some(cents) if a.balance_derived && !a.opening_balance_date.is_empty() => {
                    for p in out
                        .iter_mut()
                        .take_while(|p| p.date < a.opening_balance_date)
                        .filter(|p| last_iso.as_deref().is_none_or(|l| p.date.as_str() <= l))
                    {
                        p.balance_cents -= cents;
                    }
                    a.opening_balance_date.as_str()
                }
                _ => "",
            };
            known_from = Some(known_from.map_or(opening, |k| k.min(opening)));
        }
        // A manual loan is known from its anchor on (#3016): a later opening date of another
        // account must not cut its course off.
        if let Some(anchor) = loan_known_from.as_deref() {
            known_from = known_from.map(|k| k.min(anchor));
        }
        if let Some(first) = known_from
            && depot_series.is_none()
            && crypto.is_empty()
            && valuation.is_none()
        {
            out.retain(|p| p.date.as_str() >= first);
        }
        // Depot values enter directly. Before its first point a depot walks back over its own
        // bookings from that first value (none: it stays at it), so it never jumps into a chart
        // that cannot say "partial sum" (that is `depot_value_history`'s job). Without other
        // accounts and bookings the history starts on the first day a depot has a value.
        if let Some(depots) = depot_series {
            let mut first_known = depots.covered.iter().position(|&c| c > 0).unwrap_or(0);
            for (p, v) in out.iter_mut().zip(&depots.values) {
                p.balance_cents += v;
            }
            for (id, first_day, first_value) in &depots.firsts {
                let Ok(first) = jiff::civil::Date::strptime("%Y-%m-%d", first_day) else {
                    continue;
                };
                let k = crate::dates::days_between(start, first);
                if k <= 0 {
                    continue;
                }
                let booked = super::balances::booked_per_day(db, &[*id], &from, Some(first_day))?;
                if !booked.is_empty() {
                    first_known = 0; // its walk back is real history
                }
                let mut value = *first_value;
                for i in (0..k as usize).rev() {
                    value -= booked.get(&out[i + 1].date).copied().unwrap_or(0);
                    out[i].balance_cents += value;
                }
            }
            if active_book.is_empty() && cutoff_book.is_empty() && valuation.is_none() {
                // a manual loan's course from its anchor on is real history too (#3016)
                if let Some(anchor) = loan_known_from.as_deref() {
                    let loan_first = out
                        .iter()
                        .position(|p| p.date.as_str() >= anchor)
                        .unwrap_or(out.len());
                    first_known = first_known.min(loan_first);
                }
                out.drain(..first_known);
            }
        }
        if let Some(values) = valuation {
            for (p, v) in out.iter_mut().zip(values) {
                p.balance_cents += v;
            }
        }
        Ok(BalanceHistoryWithVisa {
            points: out,
            active_account_ids,
            contributions,
        })
    }

    /// `days == 0` of [`Self::balance_history`]: the days from the one before the oldest booking (or
    /// manual-loan anchor, #3016) of `ids` up to today, at least 1.
    ///
    /// `ids` may include depots: they rarely have bookings, so a caller with depots widens the
    /// range itself from the first depot value.
    pub(crate) fn whole_history_days(
        db: &rusqlite::Connection,
        ids: &[i64],
        manual_loans: &[(i64, String)],
        today: jiff::civil::Date,
    ) -> CoreResult<u32> {
        let mut oldest: Option<String> = None;
        for id in ids {
            let booked: Option<String> = db.query_row(
                "SELECT MIN(booking_date) FROM transactions
                  WHERE account_id = ?1 AND deleted_ms IS NULL",
                params![id],
                |r| r.get(0),
            )?;
            // A manual loan may keep own bookings after a kind change round trip: its course
            // still starts at the anchor when that is earlier.
            let anchor = manual_loans
                .iter()
                .find(|l| l.0 == *id)
                .map(|l| l.1.clone());
            let first = match (booked, anchor) {
                (Some(b), Some(a)) => Some(b.min(a)),
                (b, a) => b.or(a),
            };
            oldest = match (oldest, first) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
        }
        // one extra point: the balance before the first booking
        Ok(oldest
            .as_deref()
            .and_then(crate::dates::parse_iso)
            .map_or(1, |d| {
                (crate::dates::days_between(d, today) + 2).clamp(1, i64::from(u32::MAX)) as u32
            }))
    }

    fn depot_value_history_inner(
        &self,
        account_ids: Vec<i64>,
        days: u32,
        aggregate: bool,
    ) -> Result<Vec<DepotValuePoint>, CoreError> {
        let db = self.db()?;
        let accounts = Self::list_accounts_locked(&db)?;
        Self::depot_value_history_of(&db, &accounts, "EUR", account_ids, days, aggregate)
    }

    /// [`Self::depot_value_history_inner`] under a lock the caller holds, over its account list.
    pub(crate) fn depot_value_history_of(
        db: &rusqlite::Connection,
        accounts: &[Account],
        currency: &str,
        account_ids: Vec<i64>,
        days: u32,
        aggregate: bool,
    ) -> Result<Vec<DepotValuePoint>, CoreError> {
        Self::depot_value_points_of(
            db,
            accounts,
            currency,
            account_ids,
            days,
            aggregate,
            aggregate,
        )
    }

    /// [`Self::depot_value_history_of`]; `skip_uncovered` leaves out the days on which no depot is
    /// covered (the aggregate chart). Without it every day from the first covered one to the last
    /// one with a depot comes back, with its real coverage (the wealth history, #3728).
    pub(crate) fn depot_value_points_of(
        db: &rusqlite::Connection,
        accounts: &[Account],
        currency: &str,
        account_ids: Vec<i64>,
        days: u32,
        aggregate: bool,
        skip_uncovered: bool,
    ) -> Result<Vec<DepotValuePoint>, CoreError> {
        // Only depots take part in a depot history: a non-depot account in the
        // same group (e.g. a cash account) must not make a lone USD depot look
        // like a multi-currency selection (#3996).
        let has_scope = !account_ids.is_empty();
        let selected: std::collections::HashSet<i64> = account_ids.into_iter().collect();
        let depots: Vec<_> = accounts
            .iter()
            .filter(|a| {
                a.kind == AccountKind::Brokerage
                    && if has_scope {
                        selected.contains(&a.id)
                    } else {
                        a.in_history
                    }
            })
            .collect();
        let single = has_scope && depots.len() == 1;
        let ids: Vec<i64> = depots
            .iter()
            .filter(|a| single || a.currency == currency)
            .map(|a| a.id)
            .collect();
        let today = crate::dates::today();
        let start = today - crate::dates::days(days.max(1) as i64 - 1);
        let cutoff = if aggregate {
            crate::depot_values::ArchiveCutoff::BeforeArchiveDay
        } else {
            crate::depot_values::ArchiveCutoff::ThroughArchiveDay
        };
        let Some(series) = crate::depot_values::series(db, &ids, start, today, false, cutoff)?
        else {
            return Ok(vec![]);
        };
        let Some(first) = series.covered.iter().position(|&c| c > 0) else {
            return Ok(vec![]);
        };
        let last = series
            .total_depots
            .iter()
            .rposition(|&t| t > 0)
            .unwrap_or(first);
        let full =
            |i: usize| series.total_depots[i] > 0 && series.covered[i] == series.total_depots[i];
        // the day of the point before, to tell whether the same depots stand behind both sums
        let mut before: Option<usize> = None;
        Ok((first..=last)
            .filter(|&i| !skip_uncovered || series.covered[i] > 0)
            .map(|i| {
                let coverage_changed = before.is_some_and(|b| {
                    series.contributors[b] != series.contributors[i] && !(full(b) && full(i))
                });
                before = Some(i);
                DepotValuePoint {
                    date: crate::dates::iso(start + crate::dates::days(i as i64)),
                    value_cents: series.values[i],
                    covered_depots: series.covered[i],
                    total_depots: series.total_depots[i],
                    coverage_changed,
                }
            })
            .collect())
    }
}

#[uniffi::export]
impl Vault {
    /// Syncs: the newer edit wins, and the name the account already has is no edit.
    pub fn rename_account(&self, account_id: i64, name: String) -> Result<(), CoreError> {
        let db = self.db()?;
        db.execute(
            "UPDATE accounts SET name = ?1, name_ms = next_version_stamp(name_ms)
              WHERE id = ?2 AND name IS NOT ?1",
            params![name, account_id],
        )?;
        let exists: bool = db.query_row(
            "SELECT EXISTS (SELECT 1 FROM accounts WHERE id = ?1)",
            [account_id],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(CoreError::NotFound {
                what: trf("Konto {0}", &[&account_id]),
            });
        }
        Ok(())
    }

    /// Order counts and gross order/credit values for the inclusive period, in
    /// the account's own booking currency (never a mix across currencies).
    /// Uses SQL over the full evidence, regardless of list pagination or inclusion in totals.
    pub fn order_account_summary(
        &self,
        account_id: i64,
        date_from: Option<String>,
        date_to: Option<String>,
    ) -> Result<crate::models::OrderAccountSummary, CoreError> {
        let db = self.db()?;
        db.query_row(
            "SELECT COUNT(CASE WHEN amount_cents<=0 THEN 1 END),
                    COUNT(CASE WHEN amount_cents>0 THEN 1 END),
                    COALESCE(SUM(CASE WHEN amount_cents<0 THEN -amount_cents ELSE 0 END),0),
                    COALESCE(SUM(CASE WHEN amount_cents>0 THEN amount_cents ELSE 0 END),0)
             FROM transactions WHERE account_id=?1 AND deleted_ms IS NULL
               AND currency = (SELECT currency FROM accounts WHERE id = ?1)
               AND (?2 IS NULL OR booking_date>=?2) AND (?3 IS NULL OR booking_date<=?3)",
            params![account_id, date_from, date_to],
            |r| {
                Ok(crate::models::OrderAccountSummary {
                    order_count: r.get::<_, i64>(0)? as u64,
                    credit_count: r.get::<_, i64>(1)? as u64,
                    order_value_cents: r.get(2)?,
                    credit_value_cents: r.get(3)?,
                })
            },
        )
        .map_err(Into::into)
    }

    /// The same evidence for a selection of order accounts (a single account,
    /// a user group, a kind section, a bank), one entry per booking currency —
    /// different currencies are never added up (#337: the order overview is an
    /// evidence context even while the overall money totals keep these
    /// accounts out). Empty `account_ids` returns no entry.
    pub fn order_selection_summary(
        &self,
        account_ids: Vec<i64>,
        date_from: Option<String>,
        date_to: Option<String>,
    ) -> Result<Vec<crate::models::OrderCurrencySummary>, CoreError> {
        if account_ids.is_empty() {
            return Ok(Vec::new());
        }
        let db = self.db()?;
        let list = account_ids
            .iter()
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let mut stmt = db.prepare(&format!(
            "SELECT t.currency,
                    COUNT(CASE WHEN t.amount_cents<=0 THEN 1 END),
                    COUNT(CASE WHEN t.amount_cents>0 THEN 1 END),
                    COALESCE(SUM(CASE WHEN t.amount_cents<0 THEN -t.amount_cents ELSE 0 END),0),
                    COALESCE(SUM(CASE WHEN t.amount_cents>0 THEN t.amount_cents ELSE 0 END),0)
             FROM transactions t
             WHERE t.deleted_ms IS NULL AND t.account_id IN ({list})
               AND (?1 IS NULL OR t.booking_date>=?1) AND (?2 IS NULL OR t.booking_date<=?2)
             GROUP BY t.currency",
        ))?;
        let rows = stmt.query_map(params![date_from, date_to], |r| {
            Ok(crate::models::OrderCurrencySummary {
                currency: r.get(0)?,
                order_count: r.get::<_, i64>(1)? as u64,
                credit_count: r.get::<_, i64>(2)? as u64,
                order_value_cents: r.get(3)?,
                credit_value_cents: r.get(4)?,
            })
        })?;
        let mut out: Vec<crate::models::OrderCurrencySummary> = rows.collect::<Result<_, _>>()?;
        if out.is_empty() {
            // no booking in the range: zeros in the selection's own currency
            // (like the single-account summary), never a missing header value
            let currency: String = db
                .query_row(
                    &format!(
                        "SELECT COALESCE(NULLIF(currency, ''), 'EUR') FROM accounts
                          WHERE id IN ({list}) AND deleted_ms IS NULL ORDER BY id LIMIT 1"
                    ),
                    [],
                    |r| r.get(0),
                )
                .unwrap_or_else(|_| "EUR".into());
            out.push(crate::models::OrderCurrencySummary {
                currency,
                ..Default::default()
            });
        }
        // primary currency first: EUR, then the largest order value, then name
        out.sort_by(|a, b| {
            let key = |s: &crate::models::OrderCurrencySummary| {
                (
                    s.currency != "EUR",
                    std::cmp::Reverse(s.order_value_cents),
                    s.currency.clone(),
                )
            };
            key(a).cmp(&key(b))
        });
        Ok(out)
    }

    /// Changes the account type (Kontoart), e.g. a checking account that is really a card.
    /// Syncs like the name (#2164): the newer edit wins, and choosing the kind the
    /// account already has is no edit.
    pub fn set_account_kind(&self, account_id: i64, kind: AccountKind) -> Result<(), CoreError> {
        let db = self.db()?;
        let tx = db.unchecked_transaction()?;
        if !Self::apply_account_kind(&tx, account_id, kind, None)? {
            return Err(CoreError::NotFound {
                what: trf("Konto {0}", &[&account_id]),
            });
        }
        tx.commit()?;
        Ok(())
    }

    /// Sets the account owner (Kontoinhaber); empty clears it. Syncs like the
    /// name (#2164): the newer edit wins, the same owner again is no edit.
    pub fn set_account_owner(&self, account_id: i64, owner: String) -> Result<(), CoreError> {
        let db = self.db()?;
        db.execute(
            "UPDATE accounts SET owner = ?1, owner_ms = next_version_stamp(owner_ms)
              WHERE id = ?2 AND owner IS NOT ?1",
            params![owner.trim(), account_id],
        )?;
        let exists: bool = db.query_row(
            "SELECT EXISTS (SELECT 1 FROM accounts WHERE id = ?1)",
            [account_id],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(CoreError::NotFound {
                what: trf("Konto {0}", &[&account_id]),
            });
        }
        Ok(())
    }

    /// Sets the IBAN of an account the bank delivers without one (#2607), e.g. the Trade
    /// Republic cash account, so it can be the target of an Umbuchung and transfers to it
    /// count as own. Empty clears it. Only while the account's IBAN is empty or was typed
    /// in (`Account::iban_editable`): a bank's IBAN stays. Syncs like the owner: the newer
    /// edit wins, the same IBAN again is no edit.
    pub fn set_account_iban(&self, account_id: i64, iban: String) -> Result<(), CoreError> {
        let iban = crate::iban::normalize_iban(&iban);
        if !iban.is_empty() && !crate::iban::validate_iban(&iban) {
            return Err(CoreError::invalid(tr("Die IBAN ist ungültig.")));
        }
        let db = self.db()?;
        let editable: Option<bool> = db
            .query_row(
                "SELECT IFNULL(iban, '') = '' OR iban_ms > 0 FROM accounts
                  WHERE id = ?1 AND deleted_ms IS NULL",
                [account_id],
                |r| r.get(0),
            )
            .optional()?;
        match editable {
            None => Err(CoreError::NotFound {
                what: trf("Konto {0}", &[&account_id]),
            }),
            Some(false) => Err(CoreError::invalid(tr(
                "Die IBAN dieses Kontos kommt von der Bank und lässt sich nicht ändern.",
            ))),
            Some(true) => {
                // two own accounts with one IBAN would make the Umbuchung target ambiguous;
                // compared normalised: a bank's IBAN may hold other spaces (U+00A0)
                let others: Vec<String> = db
                    .prepare(
                        "SELECT iban FROM accounts WHERE id <> ?1 AND deleted_ms IS NULL
                            AND IFNULL(iban, '') <> ''",
                    )?
                    .query_map([account_id], |r| r.get(0))?
                    .collect::<Result<_, _>>()?;
                if !iban.is_empty()
                    && others
                        .iter()
                        .any(|o| crate::iban::normalize_iban(o) == iban)
                {
                    return Err(CoreError::invalid(tr(
                        "Diese IBAN gehört schon zu einem anderen Konto.",
                    )));
                }
                db.execute(
                    "UPDATE accounts SET iban = ?1, iban_ms = next_version_stamp(iban_ms)
                      WHERE id = ?2 AND IFNULL(iban, '') IS NOT ?1",
                    params![iban, account_id],
                )?;
                Ok(())
            }
        }
    }

    /// Sets the account note (#512); empty clears it. Syncs like the name: the
    /// newer edit wins (#980), so saving an unchanged note keeps its stamp, and
    /// an edit is always newer than the note it replaces (a note from a device
    /// whose clock runs ahead must not win over it).
    pub fn set_account_note(&self, account_id: i64, note: String) -> Result<(), CoreError> {
        let db = self.db()?;
        let n = db.execute(
            "UPDATE accounts SET note = ?1, note_ms = next_version_stamp(note_ms)
             WHERE id = ?2 AND note IS NOT ?1",
            params![note.trim(), account_id],
        )?;
        if n > 0 {
            db.execute(
                "DELETE FROM settings WHERE key = ?1",
                [crate::user_groups::moved_notes_key(account_id)],
            )?;
        }
        let exists = n > 0
            || db.query_row(
                "SELECT EXISTS (SELECT 1 FROM accounts WHERE id = ?1)",
                [account_id],
                |r| r.get(0),
            )?;
        if !exists {
            return Err(CoreError::NotFound {
                what: trf("Konto {0}", &[&account_id]),
            });
        }
        Ok(())
    }

    /// Sets (or clears with `None`) the original loan amount of an account.
    /// Syncs like the name (#2164): the newer edit wins, the same amount again
    /// is no edit. The amount derived from the bookings is not stamped.
    pub fn set_account_initial_balance(
        &self,
        account_id: i64,
        cents: Option<i64>,
    ) -> Result<(), CoreError> {
        let cents = cents.map(|c| c.abs()).filter(|c| *c > 0);
        let db = self.db()?;
        db.execute(
            "UPDATE accounts SET initial_balance_cents = ?1,
                    initial_balance_ms = next_version_stamp(initial_balance_ms)
              WHERE id = ?2 AND initial_balance_cents IS NOT ?1",
            params![cents, account_id],
        )?;
        let exists: bool = db.query_row(
            "SELECT EXISTS (SELECT 1 FROM accounts WHERE id = ?1)",
            [account_id],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(CoreError::NotFound {
                what: trf("Konto {0}", &[&account_id]),
            });
        }
        Ok(())
    }

    /// What the sidebar shows in place of the bank name (#1467): `None` the
    /// bank name, `Some` the trimmed text, `""` nothing. Syncs like the note:
    /// the newer edit wins; the same choice again is no edit.
    pub fn set_account_bank_label(
        &self,
        account_id: i64,
        label: Option<String>,
    ) -> Result<(), CoreError> {
        let label = label.map(|l| l.trim().to_string());
        let db = self.db()?;
        let (current, stamp): (Option<String>, i64) = db
            .query_row(
                "SELECT bank_label, bank_label_ms FROM accounts
                  WHERE id = ?1 AND deleted_ms IS NULL",
                [account_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| CoreError::NotFound {
                what: trf("Konto {0}", &[&account_id]),
            })?;
        if current == label {
            return Ok(());
        }
        let now = crate::dates::next_version_stamp(stamp);
        db.execute(
            "UPDATE accounts SET bank_label = ?2, bank_label_ms = ?3 WHERE id = ?1",
            params![account_id, label, now],
        )?;
        Ok(())
    }

    /// Whether this account counts towards the overall money totals (#337).
    /// Its own switch: the group (or a group that group is in) and archiving
    /// can still keep the account out — see the effective `Account.in_total`.
    /// Syncs like the group flag: a per-field stamp, the newer edit wins (an
    /// equal stamp breaks the tie towards `true` in the merge).
    pub fn set_account_include_in_total(
        &self,
        account_id: i64,
        include_in_total: bool,
    ) -> Result<(), CoreError> {
        let db = self.db()?;
        let (current, stamp): (bool, i64) = db
            .query_row(
                "SELECT include_in_total != 0, total_ms FROM accounts
                  WHERE id = ?1 AND deleted_ms IS NULL",
                [account_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| CoreError::NotFound {
                what: trf("Konto {0}", &[&account_id]),
            })?;
        if current == include_in_total {
            return Ok(()); // no change, no new stamp (sync keeps its win)
        }
        // strictly above the stored stamp, so a merge can order every edit
        let now = crate::dates::next_version_stamp(stamp);
        db.execute(
            "UPDATE accounts SET include_in_total = ?2, total_ms = ?3 WHERE id = ?1",
            params![account_id, include_in_total, now],
        )?;
        Ok(())
    }
}

/// Columns of a securities position, in the order [`holding_from_row`] reads them.
pub(crate) const HOLDING_COLUMNS: &str =
    "h.isin, h.wkn, h.name, h.quantity, h.current_price_cents, h.purchase_price_cents, h.value_cents,
     h.prev_day_price_cents, h.prev_day_value_cents, h.profit_loss_purchase_cents, h.profit_loss_purchase_rel,
     h.profit_loss_prev_day_cents, h.profit_loss_prev_day_rel, h.custody_type,
     h.currency, h.native_price_cents, h.native_purchase_price_cents, h.native_value_cents";

/// Restricts `holdings h` to one active account, largest position first.
pub(crate) const HOLDING_FILTER: &str = "h.account_id = ?1
     AND EXISTS (SELECT 1 FROM accounts a WHERE a.id = h.account_id AND a.deleted_ms IS NULL)
     ORDER BY h.value_cents DESC, h.name, h.id";

pub(crate) fn holding_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Holding> {
    Ok(Holding {
        isin: r.get(0)?,
        wkn: r.get(1)?,
        name: r.get(2)?,
        quantity: r.get(3)?,
        current_price_cents: r.get(4)?,
        purchase_price_cents: r.get(5)?,
        value_cents: r.get(6)?,
        prev_day_price_cents: r.get(7)?,
        prev_day_value_cents: r.get(8)?,
        profit_loss_purchase_cents: r.get(9)?,
        profit_loss_purchase_rel: r.get(10)?,
        profit_loss_prev_day_cents: r.get(11)?,
        profit_loss_prev_day_rel: r.get(12)?,
        custody_type: r.get(13)?,
        currency: r.get(14)?,
        native_price_cents: r.get(15)?,
        native_purchase_price_cents: r.get(16)?,
        native_value_cents: r.get(17)?,
    })
}

pub(crate) fn holdings_from_db(
    db: &rusqlite::Connection,
    account_id: i64,
) -> Result<Vec<Holding>, CoreError> {
    // Sachwerte (#87): the items, valued today, in the same shape
    if crate::assets::is_tangible(db, account_id)? {
        return crate::assets::holdings(db, account_id);
    }
    let mut q = db.prepare(&format!(
        "SELECT {HOLDING_COLUMNS} FROM holdings h WHERE {HOLDING_FILTER}"
    ))?;
    let rows = q.query_map([account_id], holding_from_row)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

#[cfg(test)]
mod kind_owner_tests {
    use super::*;

    #[test]
    fn set_kind_moves_account_to_kind_section_and_persists() {
        let dir = std::env::temp_dir().join(format!("gc-kind-move-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path: String = dir.join("v.db").to_string_lossy().into();
        let section_of = |v: &Vault, id: i64| {
            let groups = v.list_account_groups().unwrap();
            let hits: Vec<_> = groups
                .iter()
                .filter(|g| g.accounts.iter().any(|a| a.id == id))
                .map(|g| g.name.clone())
                .collect();
            assert_eq!(hits.len(), 1);
            hits[0].clone()
        };
        let v = Vault::open(path.clone(), vec![7u8; 32]).unwrap();
        let id = {
            let db = v.db().unwrap();
            let (g, s, o) = crate::connectors::group_for(AccountKind::Checking);
            let gid = Vault::ensure_group(&db, g, s, o).unwrap();
            db.execute(
                "INSERT INTO accounts(group_id, external_ref, name) VALUES (?1, 'X', 'Konto')",
                [gid],
            )
            .unwrap();
            db.last_insert_rowid()
        };
        let before = section_of(&v, id);
        v.set_account_kind(id, AccountKind::CreditCard).unwrap();
        let after = section_of(&v, id);
        assert_ne!(before, after);
        drop(v);
        let v = Vault::open(path, vec![7u8; 32]).unwrap();
        assert_eq!(section_of(&v, id), after);
        drop(v);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn set_kind_and_owner() {
        let dir = std::env::temp_dir().join(format!("gc-kind-owner-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let v = Vault::open(dir.join("v.db").to_string_lossy().into(), vec![7u8; 32]).unwrap();
        let id = {
            let db = v.db().unwrap();
            db.execute("INSERT INTO account_groups(name) VALUES ('G')", [])
                .unwrap();
            let g = db.last_insert_rowid();
            db.execute(
                "INSERT INTO accounts(group_id, external_ref, name) VALUES (?1, 'X', 'Konto')",
                [g],
            )
            .unwrap();
            db.last_insert_rowid()
        };
        v.set_account_kind(id, AccountKind::CreditCard).unwrap();
        v.set_account_owner(id, "  Erika Muster ".into()).unwrap();
        let a = v
            .list_accounts()
            .unwrap()
            .into_iter()
            .find(|a| a.id == id)
            .unwrap();
        assert_eq!(a.kind, AccountKind::CreditCard);
        assert_eq!(a.owner, "Erika Muster");
        v.set_account_owner(id, String::new()).unwrap();
        assert!(v.set_account_kind(id + 999, AccountKind::Cash).is_err());
        drop(v);
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod bank_code_tests {
    use super::*;

    fn open(name: &str) -> (std::sync::Arc<Vault>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("gc-{}-{}", name, std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let v = Vault::open(dir.join("v.db").to_string_lossy().into(), vec![7u8; 32]).unwrap();
        (v, dir)
    }

    /// Zwei Banken mit demselben Anmeldenamen sind zwei Zugänge, solange die Bankleitzahl
    /// mitgeht — der Schlüssel ist dann `fints:<blz>`. Vorher fielen beide auf `fints`
    /// zusammen, und `begin_sync` fand über `ConnectorKind::fints_blz` keine FinTS-URL.
    #[test]
    fn same_login_with_different_bank_codes_stays_two_connections() {
        let (v, dir) = open("bankcode-split");
        let dkb = v
            .add_bank_connection_with_bank_code(
                ConnectorKind::FinTsGeneric,
                "12030000".to_string(),
                "DKB".to_string(),
                "demo".to_string(),
            )
            .unwrap();
        let ing = v
            .add_bank_connection_with_bank_code(
                ConnectorKind::FinTsGeneric,
                "50010517".to_string(),
                "ING".to_string(),
                "demo".to_string(),
            )
            .unwrap();

        assert_ne!(dkb, ing, "gleicher Login, andere BLZ: zwei Zugänge");
        assert_eq!(2, v.list_bank_connections().unwrap().len());

        // Dieselbe Bank noch einmal: derselbe Zugang, nichts doppelt.
        let again = v
            .add_bank_connection_with_bank_code(
                ConnectorKind::FinTsGeneric,
                "12030000".to_string(),
                "DKB".to_string(),
                "demo".to_string(),
            )
            .unwrap();
        assert_eq!(dkb, again);
        drop(v);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Ohne Bankleitzahl bleibt es beim bisherigen Verhalten (Schlüssel = Zugangsart).
    #[test]
    fn without_a_bank_code_the_old_key_is_used() {
        let (v, dir) = open("bankcode-empty");
        let plain = v
            .add_bank_connection_with_bank_code(
                ConnectorKind::FinTsGeneric,
                String::new(),
                "Testbank".to_string(),
                "demo".to_string(),
            )
            .unwrap();
        let same = v
            .add_bank_connection(
                ConnectorKind::FinTsGeneric,
                "Testbank".to_string(),
                "demo".to_string(),
            )
            .unwrap();
        assert_eq!(
            plain, same,
            "leere BLZ verhält sich wie add_bank_connection"
        );
        drop(v);
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod uncategorised_count_tests {
    use super::*;

    /// The account's number of uncategorised bookings counts a split booking once,
    /// however many parts lack a category (#2885).
    #[test]
    fn list_accounts_counts_a_split_booking_once_as_uncategorised() {
        let dir = crate::test_support::TempDir::new("uncategorised-split");
        let v = Vault::open(dir.join("v.db").to_string_lossy().into(), vec![7u8; 32]).unwrap();
        let cash = v
            .create_offline_account("Cash".into(), AccountKind::Cash, "EUR".into(), 0)
            .unwrap();
        let open = |v: &Vault| {
            v.list_accounts()
                .unwrap()
                .iter()
                .find(|a| a.id == cash)
                .unwrap()
                .uncategorized_count
        };
        assert_eq!(open(&v), 0);
        let book = |v: &Vault| {
            v.save_manual_booking(
                cash,
                None,
                crate::offline::ManualBookingSetup {
                    booking_date: "2024-03-05".into(),
                    amount_cents: -50_00,
                    counterparty: "Shop".into(),
                    purpose: String::new(),
                    category_id: None,
                    note: String::new(),
                },
            )
            .unwrap()
        };
        let part = |category_id, amount_cents| crate::models::TransactionSplitInput {
            uuid: None,
            category_id,
            amount_cents,
            note: String::new(),
        };
        // two parts without a category: one open booking
        let split = book(&v);
        v.set_transaction_splits(split, vec![part(None, -30_00), part(None, -20_00)])
            .unwrap();
        assert_eq!(open(&v), 1);
        // every part categorised: nothing open
        let groceries = v
            .create_category("Lebensmittel".into(), None, String::new(), String::new())
            .unwrap();
        v.set_transaction_splits(
            split,
            vec![part(Some(groceries), -30_00), part(Some(groceries), -20_00)],
        )
        .unwrap();
        assert_eq!(open(&v), 0);
    }
}

#[cfg(test)]
mod archived_history_tests {
    use super::*;

    fn open(name: &str) -> (crate::test_support::TempDir, std::sync::Arc<Vault>) {
        let dir = crate::test_support::TempDir::new(name);
        let v = Vault::open(dir.join("v.db").to_string_lossy().into(), vec![7u8; 32]).unwrap();
        (dir, v)
    }

    fn noon_unix(d: jiff::civil::Date) -> i64 {
        jiff::tz::TimeZone::system()
            .to_ambiguous_timestamp(d.at(12, 0, 0, 0))
            .compatible()
            .unwrap()
            .as_second()
    }

    fn add_cash(
        v: &Vault,
        ext: &str,
        balance: i64,
        balance_date: &str,
        conn_id: Option<i64>,
    ) -> i64 {
        let db = v.db().unwrap();
        let (g, s, o) = crate::connectors::group_for(AccountKind::Checking);
        let gid = Vault::ensure_group(&db, g, s, o).unwrap();
        db.execute(
            "INSERT INTO accounts(connection_id, group_id, external_ref, name, kind, currency, balance_cents, balance_date)
             VALUES (?1, ?2, ?3, ?3, 'checking', 'EUR', ?4, ?5)",
            params![conn_id, gid, ext, balance, balance_date],
        )
        .unwrap();
        db.last_insert_rowid()
    }

    fn book(v: &Vault, account_id: i64, ext: &str, date: &str, amount: i64) {
        v.db()
            .unwrap()
            .execute(
                "INSERT INTO transactions(account_id, external_id, booking_date, value_date, amount_cents, currency)
                 VALUES (?1, ?2, ?3, ?3, ?4, 'EUR')",
                params![account_id, ext, date, amount],
            )
            .unwrap();
    }

    fn archive_on(v: &Vault, account_id: i64, d: jiff::civil::Date) {
        let ts = noon_unix(d);
        v.db()
            .unwrap()
            .execute(
                "UPDATE accounts SET archived_unix = ?1, archived_ms = ?2 WHERE id = ?3",
                params![ts, ts * 1000, account_id],
            )
            .unwrap();
    }

    #[test]
    fn visa_history_contribution_ignores_unrelated_future_bookings() {
        let (_dir, v) = open("visa-history-contribution");
        let today = crate::dates::today();
        let date = crate::dates::iso(today);
        let conn = v
            .add_bank_connection(ConnectorKind::AmazonVisa, "Card".into(), "demo".into())
            .unwrap();
        let card = add_cash(&v, "card", -70_000, &date, Some(conn));
        v.db()
            .unwrap()
            .execute(
                "UPDATE accounts SET kind = 'credit_card', credit_limit_cents = 500000,
                    available_credit_cents = 425000 WHERE id = ?1",
                [card],
            )
            .unwrap();
        let cash = v
            .create_offline_account("Offline".into(), AccountKind::Cash, "EUR".into(), 210_000)
            .unwrap();
        book(
            &v,
            cash,
            "future",
            &crate::dates::iso(today + crate::dates::days(1)),
            -10_000,
        );
        v.set_account_opening_balance(cash, Some(210_000), date)
            .unwrap();
        let ids = vec![card, cash];
        let listed: i64 = v
            .list_accounts()
            .unwrap()
            .iter()
            .map(|a| a.balance_cents)
            .sum();
        let booked = v.balance_history_aggregate(ids.clone(), 2).unwrap();
        let history = v.balance_history_with_visa(ids, 2, true).unwrap();
        assert_eq!(listed, 130_000);
        assert_eq!(history.points.last().unwrap().balance_cents, 140_000);
        assert_eq!(
            booked
                .iter()
                .map(|p| (&p.date, p.balance_cents))
                .collect::<Vec<_>>(),
            history
                .points
                .iter()
                .map(|p| (&p.date, p.balance_cents))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            history.contributions,
            vec![VisaHistoryContribution {
                account_id: card,
                booked_cents: -70_000,
                contribution_cents: -70_000,
                used_cents: 75_000,
            }]
        );
    }

    #[test]
    fn derived_visa_history_contribution_removes_future_bookings_once() {
        let (_dir, v) = open("derived-visa-history");
        let today = crate::dates::today();
        let date = crate::dates::iso(today);
        let tomorrow = crate::dates::iso(today + crate::dates::days(1));
        let conn = v
            .add_bank_connection(ConnectorKind::AmazonVisa, "Card".into(), "demo".into())
            .unwrap();
        let card = add_cash(&v, "card", 0, &date, Some(conn));
        v.db()
            .unwrap()
            .execute(
                "UPDATE accounts SET kind = 'credit_card', balance_derived = 1,
                    credit_limit_cents = 500000, available_credit_cents = 425000 WHERE id = ?1",
                [card],
            )
            .unwrap();
        Vault::set_setting_inner(
            &v.db().unwrap(),
            &Vault::visa_credit_observation_key(card),
            &date,
        )
        .unwrap();
        book(&v, card, "posted", &date, -70_000);
        book(&v, card, "future", &tomorrow, -10_000);
        crate::opening_balance::recompute(&v.db().unwrap(), card).unwrap();
        let account = v
            .list_accounts()
            .unwrap()
            .into_iter()
            .find(|a| a.id == card)
            .unwrap();
        assert!(account.balance_derived);
        assert_eq!(account.balance_cents, -80_000);
        assert_eq!(account.balance_date, tomorrow);
        let history = v.balance_history_with_visa(vec![card], 2, false).unwrap();
        assert_eq!(history.points.last().unwrap().balance_cents, -70_000);
        assert_eq!(
            v.balance_history(vec![card], 2)
                .unwrap()
                .last()
                .unwrap()
                .balance_cents,
            -70_000
        );
        assert_eq!(
            history.contributions,
            vec![VisaHistoryContribution {
                account_id: card,
                booked_cents: -80_000,
                contribution_cents: -70_000,
                used_cents: 75_000,
            }]
        );
    }

    #[test]
    fn derived_visa_history_contribution_respects_opening_date() {
        let (_dir, v) = open("derived-visa-opening-date");
        let today = crate::dates::today();
        let date = crate::dates::iso(today);
        let tomorrow = crate::dates::iso(today + crate::dates::days(1));
        let conn = v
            .add_bank_connection(ConnectorKind::AmazonVisa, "Card".into(), "demo".into())
            .unwrap();
        let card = add_cash(&v, "card", 0, &date, Some(conn));
        v.db()
            .unwrap()
            .execute(
                "UPDATE accounts SET kind = 'credit_card', balance_derived = 1,
                    credit_limit_cents = 500000, available_credit_cents = 425000 WHERE id = ?1",
                [card],
            )
            .unwrap();
        Vault::set_setting_inner(
            &v.db().unwrap(),
            &Vault::visa_credit_observation_key(card),
            &date,
        )
        .unwrap();
        let cash = v
            .create_offline_account("Offline".into(), AccountKind::Cash, "EUR".into(), 210_000)
            .unwrap();
        for (opening_date, contribution) in [(tomorrow, 0), (date, -70_000)] {
            v.set_account_opening_balance(card, Some(-70_000), opening_date)
                .unwrap();
            let ids = vec![card, cash];
            let booked = v.balance_history_aggregate(ids.clone(), 2).unwrap();
            let history = v.balance_history_with_visa(ids, 2, true).unwrap();
            assert_eq!(booked.last().unwrap().balance_cents, 210_000 + contribution);
            assert_eq!(
                history.points.last().unwrap().balance_cents,
                booked.last().unwrap().balance_cents
            );
            assert_eq!(
                history.contributions,
                vec![VisaHistoryContribution {
                    account_id: card,
                    booked_cents: -70_000,
                    contribution_cents: contribution,
                    used_cents: 75_000,
                }]
            );
        }
    }

    #[test]
    fn archived_cash_bank_switch_and_leftover_cutoff_in_balance_history() {
        let (_dir, v) = open("archived-cash-history");
        let today = crate::dates::today();
        let d = |n: i64| today - crate::dates::days(n);
        let f = |n: i64| crate::dates::iso(d(n));
        let conn = v
            .add_bank_connection(ConnectorKind::FinTsGeneric, "Bank".into(), "u".into())
            .unwrap();

        // Emptied old account (bank switch on d(2)): balance 0 on d(2), transferred -1_000_00 out.
        let old_zero = add_cash(&v, "old-zero", 0, &f(2), Some(conn));
        book(&v, old_zero, "t1", &f(2), -1_000_00);
        archive_on(&v, old_zero, d(2));

        // Active new account receives +1_000_00 on d(2).
        let active = add_cash(&v, "active", 1_000_00, &f(0), Some(conn));
        book(&v, active, "t2", &f(2), 1_000_00);

        // Archived account with non-zero leftover balance (500_00 as of d(4), booked -100_00 on d(3),
        // and a post-archive booking -50_00 on d(1)). Archived on d(2): included through d(3) (400_00),
        // cut off to 0 from d(2) onward in aggregates.
        let old_leftover = add_cash(&v, "old-leftover", 500_00, &f(4), Some(conn));
        book(&v, old_leftover, "t3", &f(3), -100_00);
        book(&v, old_leftover, "t4", &f(1), -50_00);
        archive_on(&v, old_leftover, d(2));

        // Archived offline account (`balance_derived = true`): opening 300_00, booking -100_00 on d(3) -> 200_00.
        let old_derived = v
            .create_offline_account("Offline".into(), AccountKind::Cash, "EUR".into(), 300_00)
            .unwrap();
        book(&v, old_derived, "t5", &f(3), -100_00);
        v.set_account_opening_balance(old_derived, Some(300_00), f(4))
            .unwrap();
        archive_on(&v, old_derived, d(2));

        // Excluded archived account must stay out of both current totals and history.
        let old_excluded = add_cash(&v, "old-excluded", 9_999_00, &f(2), Some(conn));
        archive_on(&v, old_excluded, d(2));
        v.set_account_include_in_total(old_excluded, false).unwrap();

        let accs = v.list_accounts().unwrap();
        let active_total: i64 = accs
            .iter()
            .filter(|a| a.in_total)
            .map(|a| a.balance_cents)
            .sum();
        assert_eq!(
            active_total, 1_000_00,
            "current total excludes all archived accounts"
        );
        assert!(accs.iter().find(|a| a.id == old_zero).unwrap().in_history);
        assert!(
            accs.iter()
                .find(|a| a.id == old_leftover)
                .unwrap()
                .in_history
        );
        assert!(
            accs.iter()
                .find(|a| a.id == old_derived)
                .unwrap()
                .in_history
        );
        assert!(
            !accs
                .iter()
                .find(|a| a.id == old_excluded)
                .unwrap()
                .in_history
        );

        // Expected per day (cutoff starts on archive day d(2)):
        // d(4): old_zero=1000 + active=0 + old_leftover=500 + old_derived=300 = 1800
        // d(3): old_zero=1000 + active=0 + old_leftover=400 + old_derived=200 = 1600
        // d(2): active=1000 (archived accounts cut off on archive day d(2))
        // d(1): active=1000
        // d(0): active=1000
        let hist = v.balance_history(vec![], 5).unwrap();
        let vals: Vec<(String, i64)> = hist
            .into_iter()
            .map(|p| (p.date, p.balance_cents))
            .collect();
        assert_eq!(
            vals,
            vec![
                (f(4), 1_800_00),
                (f(3), 1_600_00),
                (f(2), 1_000_00),
                (f(1), 1_000_00),
                (f(0), 1_000_00),
            ]
        );

        // M1: Single-account selection of an archived cash account preserves its real balance history without zeroing out.
        let single = v.balance_history(vec![old_leftover], 5).unwrap();
        let single_vals: Vec<i64> = single.into_iter().map(|p| p.balance_cents).collect();
        assert_eq!(single_vals, vec![500_00, 400_00, 400_00, 350_00, 350_00]);

        // Archived account in a subgroup of an excluded parent group stays excluded from history.
        let parent = v
            .create_user_group("Extern".into(), "folder".into())
            .unwrap();
        let child = v
            .create_user_group("Archiv".into(), "folder".into())
            .unwrap();
        v.set_user_group_parent(child.clone(), Some(parent.clone()))
            .unwrap();
        v.move_account_to_group(old_leftover, Some(child), None)
            .unwrap();
        v.update_user_group(parent, "Extern".into(), "folder".into(), false)
            .unwrap();
        let acc = v
            .list_accounts()
            .unwrap()
            .into_iter()
            .find(|a| a.id == old_leftover)
            .unwrap();
        assert!(!acc.in_total && !acc.in_history);
        let hist_excl = v.balance_history(vec![], 5).unwrap();
        assert_eq!(
            hist_excl[0].balance_cents, 1_300_00,
            "excluded parent group removes archived account from history"
        );

        // An account archived strictly before `start` contributes 0 across the requested window.
        let ancient = add_cash(&v, "ancient", 777_00, &f(20), Some(conn));
        book(&v, ancient, "t6", &f(20), 777_00);
        archive_on(&v, ancient, d(15));
        let window = v.balance_history(vec![], 5).unwrap();
        assert_eq!(window.last().unwrap().balance_cents, 1_000_00);
        assert_eq!(window[0].balance_cents, 1_300_00);

        // Whole history (`days == 0`) reaches back to the archived account's oldest booking.
        let full = v.balance_history(vec![], 0).unwrap();
        assert_eq!(full.first().unwrap().date, f(21));
        assert_eq!(
            full.iter().find(|p| p.date == f(20)).unwrap().balance_cents,
            // old_zero 1000 + ancient 777; the offline account's opening (300) is unknown
            // before its opening date d(4) and is taken out (#2921).
            1_777_00
        );
        assert_eq!(
            full.iter().find(|p| p.date == f(15)).unwrap().balance_cents,
            1_000_00
        );
    }

    #[test]
    fn archived_today_future_late_balance_date_and_no_fabricated_depot_lead_in() {
        let (_dir, v) = open("archived-edge-cases");
        let today = crate::dates::today();
        let d = |n: i64| today - crate::dates::days(n);
        let f = |n: i64| crate::dates::iso(d(n));
        let conn = v
            .add_bank_connection(ConnectorKind::FinTsGeneric, "Bank".into(), "u".into())
            .unwrap();

        // m1: account archived today and account archived with future timestamp both leave today's aggregate immediately.
        let active = add_cash(&v, "active", 100_00, &f(0), Some(conn));
        let arch_today = add_cash(&v, "arch-today", 200_00, &f(0), Some(conn));
        archive_on(&v, arch_today, d(0));
        let arch_future = add_cash(&v, "arch-future", 300_00, &f(0), Some(conn));
        archive_on(&v, arch_future, today + crate::dates::days(5));

        // balance_date > archive_date: balance 400_00 as of d(1), booking -100_00 on d(2), archived on d(3).
        // Before archive day d(3) (i.e. d(4)): balance was 400_00 - (-100_00) = 500_00; from d(3) onward: 0.
        let late_bal = add_cash(&v, "late-bal", 400_00, &f(1), Some(conn));
        book(&v, late_bal, "late1", &f(2), -100_00);
        archive_on(&v, late_bal, d(3));

        let hist = v.balance_history(vec![], 5).unwrap();
        let vals: Vec<(String, i64)> = hist
            .into_iter()
            .map(|p| (p.date, p.balance_cents))
            .collect();
        assert_eq!(
            vals,
            vec![
                (f(4), 1_100_00), // 100 + 200 + 300 + 500
                (f(3), 600_00),   // late_bal cut off on d(3)
                (f(2), 600_00),
                (f(1), 600_00),
                (f(0), 100_00), // arch_today & arch_future cut off on today
            ]
        );
        // Single-account query on `late_bal` keeps full balance walk without zeroing out,
        // while `balance_history_aggregate` applies the archive-day cutoff even for a lone account.
        let single_late = v.balance_history(vec![late_bal], 5).unwrap();
        assert_eq!(
            single_late
                .iter()
                .map(|p| p.balance_cents)
                .collect::<Vec<_>>(),
            vec![500_00, 500_00, 400_00, 400_00, 400_00]
        );
        let lone_agg = v.balance_history_aggregate(vec![late_bal], 5).unwrap();
        assert_eq!(
            lone_agg.iter().map(|p| p.balance_cents).collect::<Vec<_>>(),
            vec![500_00, 0, 0, 0, 0]
        );
        let _ = active;

        // m3: a depot-only window with an ancient archived cash account (last_day < start)
        // must trim the lead-in before the depot's first observation instead of fabricating days.
        let (_dir2, v2) = open("archived-no-leadin");
        let conn2 = v2
            .add_bank_connection(ConnectorKind::FinTsGeneric, "Bank".into(), "u".into())
            .unwrap();
        let ancient = add_cash(&v2, "ancient", 500_00, &f(30), Some(conn2));
        archive_on(&v2, ancient, d(20));
        let depot_id = {
            let db = v2.db().unwrap();
            let (g, s, o) = crate::connectors::group_for(AccountKind::Brokerage);
            let gid = Vault::ensure_group(&db, g, s, o).unwrap();
            db.execute(
                "INSERT INTO accounts(connection_id, group_id, external_ref, name, kind, currency, balance_cents, balance_date)
                 VALUES (?1, ?2, 'dep', 'Depot', 'brokerage', 'EUR', 100_00, ?3)",
                params![conn2, gid, f(0)],
            )
            .unwrap();
            let id = db.last_insert_rowid();
            db.execute(
                "INSERT INTO depot_values(account_id, value_date, source, quality, value_cents, observed_ms)
                 VALUES (?1, ?2, 'fetch', 'observed', 100_00, 1)",
                params![id, f(1)],
            )
            .unwrap();
            id
        };
        let _ = depot_id;
        let dep_only = v2.balance_history(vec![], 5).unwrap();
        assert_eq!(
            dep_only.iter().map(|p| p.date.clone()).collect::<Vec<_>>(),
            vec![f(1), f(0)],
            "ancient archived cash account must not prevent draining depot lead-in"
        );

        // Explicit multi-account `balance_history` (used by combined print/export statements)
        // keeps archived balances intact and carries depots back before their first observation
        // without jumping from 0; `balance_history_aggregate` applies the archive-day cutoff.
        let print_combined = v2.balance_history(vec![ancient, depot_id], 5).unwrap();
        assert_eq!(
            print_combined
                .iter()
                .map(|p| (p.date.clone(), p.balance_cents))
                .collect::<Vec<_>>(),
            vec![
                (f(4), 600_00),
                (f(3), 600_00),
                (f(2), 600_00),
                (f(1), 600_00),
                (f(0), 600_00),
            ],
            "explicit multi-account balance_history keeps archived balances and depot carry-back"
        );
        let agg_explicit = v2
            .balance_history_aggregate(vec![ancient, depot_id], 5)
            .unwrap();
        assert_eq!(
            agg_explicit
                .iter()
                .map(|p| (p.date.clone(), p.balance_cents))
                .collect::<Vec<_>>(),
            vec![(f(1), 100_00), (f(0), 100_00)],
            "balance_history_aggregate applies archive cutoff to explicit multi-account queries"
        );
    }
}
