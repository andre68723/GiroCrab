//! GiroCrab core (früher CashCrab).
//!
//! A clean-room personal-finance engine: an encrypted SQLCipher ledger,
//! hierarchical categories, keyword/regex auto-categorisation rules and a
//! modular two-phase bank connector layer (FinTS 3.0, comdirect REST,
//! PayPal Transaction Search, Trade Republic WebSocket, Enable Banking PSD2).
//!
//! Money is *always* an `i64` amount of cents (minor units). No floating point
//! value ever touches a balance or a transaction amount.
//!
//! Everything public is exported to Swift (and Kotlin, if you want) through
//! Mozilla UniFFI proc-macros.

// Stylistic lints: amounts are written as `euros_cents` (e.g. 27_65), bank
// rows are plain tuples, and `from_str` constructors return Option for UniFFI.
#![allow(
    clippy::inconsistent_digit_grouping,
    clippy::type_complexity,
    clippy::too_many_arguments,
    clippy::should_implement_trait,
    clippy::if_same_then_else
)]

uniffi::setup_scaffolding!();

pub mod app_log;
pub mod asset_classification;
pub mod asset_counterbooking;
pub mod assets;
// Android-only JNI hook: initializes rustls-platform-verifier before any
// connector dials out (see GiroCrabApplication.kt on the app side).
#[cfg(target_os = "android")]
mod android_jni;
mod bank_balance;
pub mod banking_gate;
pub mod batch_csv;
mod booking_category;
pub mod clock;
pub mod connectors;
pub mod crypto;
mod data_tables;
mod dates;
pub mod demo;
pub mod depot_debug;
pub mod depot_values;
pub mod distributions;
pub mod document_links;
pub mod documents;
pub mod ebon;
pub mod error;
pub mod export;
mod ffi;
mod fnv;
mod fsutil;
pub mod grouping;
pub mod i18n;
pub mod iban;
pub mod importers;
pub mod insights;
pub mod institutions;
pub mod loans;
pub mod local_api;
pub mod mandates;
pub mod merchants;
pub mod models;
pub mod money;
pub mod offline;
pub mod opening_balance;
pub mod partner_sync;
pub mod payday_periods;
pub mod payment_input;
#[cfg_attr(not(test), allow(dead_code))] // first used by the depot statements (#2250)
mod pdf_text;
pub mod planned;
pub mod planning;
pub mod policy_signature;
pub mod privacy;
pub mod recipients;
pub mod recurring;
pub mod refunds;
pub mod report_sanitizer;
pub mod rule_exchange;
pub mod rules;
pub mod salary;
pub mod savings;
mod schema;
pub mod search_expr;
pub mod secret;
mod securities;
pub mod security_prices;
mod security_symbols;
pub mod security_transactions;
pub mod smart_search;
pub mod standing_orders;
pub mod suggestions;
pub mod sync_log;
mod sync_merge;
#[cfg(unix)]
mod sys;
pub mod tags;
pub mod tax_allowance;
pub mod text;
pub mod user_groups;
pub mod vault;
pub mod vault_manager;
pub mod wealth_history;
pub mod wealth_optimizer;
pub mod wealth_snapshot;

#[cfg(test)]
pub(crate) mod test_support;
#[cfg(test)]
mod vault_check;

/// Entry points for `girocrab-core/fuzz`: pure parsers of external bank and
/// payment input. Results are discarded; the goal is no panic, no endless loop.
#[cfg(feature = "fuzzing")]
pub mod fuzz_hooks {
    use crate::connectors::fints::{camt, mt940, syntax};

    pub fn fints_syntax(data: &[u8]) {
        let _ = syntax::parse(data);
        let _ = syntax::parse_response(data);
        let _ = syntax::from_latin1(data);
    }

    pub fn mt940(text: &str) {
        let _ = mt940::parse(text, "fuzz", "EUR");
        let _ = mt940::parse_86(text);
    }

    pub fn camt(xml: &str) {
        let _ = camt::parse(xml, "fuzz");
        let _ = camt::parse_notbooked(xml, "fuzz");
        let _ = camt::unescape(xml);
    }

    pub fn payment(text: &str) {
        let _ = crate::payment_input::parse_payment_text(text.to_string());
        let _ = crate::payment_input::parse_epc_payload(text.to_string());
        let _ = crate::payment_input::parse_amount_loose(text.to_string());
        let _ = crate::money::parse_amount_to_cents(text.to_string());
        let _ = crate::money::parse_cents(text);
        let _ = crate::money::parse_cents_rounded(text);
        let _ = crate::money::loose_decimal(text);
    }
}

pub use connectors::{
    BankDescriptor, Challenge, ChallengeKind, SyncSession, SyncStep, TransferSession, TransferStep,
    bank_catalog,
};
pub use error::CoreError;
pub use merchants::{
    FlowKind, MerchantInfo, MerchantKind, MerchantResolver, TransferReason, resolve_merchant,
};
pub use models::*;
pub use money::{format_cents, parse_amount_to_cents};
pub use vault::Vault;

/// Version string of the core library (shown in the About/Settings screen).
pub fn core_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// True when this build carries GiroCrab's own FinTS product registration
/// (release builds only; the ID itself is never exposed).
pub fn fints_builtin_product_id_available() -> bool {
    connectors::fints::product_id::builtin_available()
}

/// Generates 32 random bytes for a new SQLCipher master key.
/// The Swift side stores it in the Keychain behind Face ID / Touch ID.
pub fn generate_master_key() -> Vec<u8> {
    use rand::Rng;
    let mut key = vec![0u8; 32];
    rand::rng().fill_bytes(&mut key);
    key
}
