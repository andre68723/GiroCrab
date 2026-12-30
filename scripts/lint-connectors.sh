#!/usr/bin/env bash
set -euo pipefail

python3 - <<'PY'
import pathlib, re, sys

root = pathlib.Path(".")
conn_dir = root / "girocrab-core/src/connectors"
allowlist = {
    "mod", "tests", "persist", "bank_directory", "fints_directory", "fints_presets",
    "types", "error", "http", "amazon_documents", "broker_documents", "document_matching", "document_resort",
    "comdirect_postbox", "dpop", "paypal_nvp",  # Submodule von paypal.rs (payPalSignatureKeys)
    "consorsbank_archive",  # Dokumentquelle neben FinTS (#1024), kein eigener Konnektor
    "ing_postbox",  # Post-Box-Quelle neben FinTS (#1465), kein eigener Konnektor
    "norisbank_postbox",  # Postfach-Downloads neben FinTS (#2379), kein eigener Konnektor
    "c24_postbox",  # Kontoauszüge aus dem C24 Web-Banking neben Enable Banking, kein eigener Konnektor
    "capabilities_export",  # Export von Bank-Faehigkeiten fuer GitHub-Issues, kein eigener Konnektor
    "sparkasse_postfach",  # e-Postfach-Fallback neben FinTS (#2633), kein eigener Konnektor
    "depot_split",  # Trennung von Verrechnungskonto und Depot beim Speichern (#2997), kein eigener Konnektor
    "depot_documents",  # Vorschlaege fuer Depot-Aktivitaeten aus PDF-Abrechnungen (#2250), kein eigener Konnektor
    "distribution_credits",  # Ausschuettungen aus Gutschriften des Verrechnungskontos, kein eigener Konnektor
}

modules = sorted(
    p.stem for p in conn_dir.glob("*.rs") if p.stem not in allowlist
) + sorted(
    p.parent.name for p in conn_dir.glob("*/mod.rs") if p.parent.name not in allowlist
)

other_rust = "\n".join(
    p.read_text(errors="ignore")
    for p in (root / "girocrab-core/src").rglob("*.rs")
    if "connectors" not in p.parts
)
ui_code = "\n".join(
    p.read_text(errors="ignore")
    for p in list((root / "GiroCrabApp/Sources").rglob("*.swift"))
             + list((root / "GiroCrabLinux").rglob("*.rs"))
             + list((root / "GiroCrabWindows").rglob("*.rs"))
)

missing = []
for m in dict.fromkeys(modules):
    alt = m.replace("_", "[-_]?")
    pat = re.compile(rf"\b{alt}\b", re.I)
    if not pat.search(other_rust) or not pat.search(ui_code):
        missing.append(m)

if missing:
    print("FEHLER: Konnektoren ohne vollstaendige Core/FFI- & UI/Katalog-Verdrahtung:", ", ".join(missing))
    sys.exit(1)

print("OK: Alle Bank-Konnektoren sind in Core und UI/Katalog verdrahtet.")
PY

python3 - <<'PY'
import pathlib, re, sys

root = pathlib.Path(".")
conn_dir = root / "girocrab-core/src/connectors"
sys.path.insert(0, str(root / "scripts"))
import sync_docs  # noqa: E402  (the BANK_MATRIX parser the README and docs/*-connector.md use)

# `booking_documents` has a single production INSERT (`documents::insert_doc`). A connector reaches it
# with a `RemoteDocument` in `FetchResult.documents` (stored by `persist::store_fetch`), a direct
# `insert_doc(` or `portal_statements::store_statement_pdf(`; a `documents_fetch_on` check alone only gates.
STORES = re.compile(r"RemoteDocument\s*\{|insert_doc\(|store_statement_pdf\(")

# Document sources next to a connector that have no `ConnectorKind` of their own:
# module -> the BANK_MATRIX row that stands for what they store.
DOCUMENT_SOURCE = {
    "c24_postbox": "C24 (Web-Banking, inoffiziell)",  # statements next to a C24 Enable Banking login
    "consorsbank_archive": "Consorsbank (Online-Archiv, inoffiziell)",  # its row has kind: None
    "ing_postbox": "ING (Post-Box, inoffiziell)",  # Post-Box next to an ING FinTS login (#1465)
    "norisbank_postbox": "norisbank (Postfach, inoffiziell)",  # Postfach next to a norisbank FinTS login (#2379)
    "sparkasse_postfach": "FinTS-Bank (BLZ + URL)",  # e-Postfach-Fallback next to a Sparkasse FinTS login (#2633)
}
# Browser-portal rows (kind: None) whose PDFs are stored via `importers/portal_statements.rs`
# (`PortalUI.swift`) rather than a Rust connector module under `connectors/`.
PORTAL_STATEMENT_ROWS = {
    "Amazon Visa (Web-Portal)",
    "American Express (Web-Portal)",
}
# Modules that store documents without such a row: module -> why it has none.
NO_DOCUMENTS_ROW = {
    "depot_documents": "speichert nur PDFs, die der Nutzer selbst beim Depot importiert (#2250), kein Abruf",
    "equateplus": "laedt Dokumente nur ueber einen eigenen Knopf, nicht beim Abruf; "
                  "wird mit #2991 Teil des Abrufs und bekommt dann Capability::Documents",
    "persist": "store_fetch legt die Dokumente aller Konnektoren ab, kein eigener Konnektor",
    "amazon_documents": "Helfer ohne Ein-/Ausgabe; to_remote_documents hat ausser Tests keinen Aufrufer",
}


def production(text):
    """The file without its top-level `#[cfg(test)]` items: a test that builds a document stores none.
    rustfmt closes a block item with a `}` alone in column 0."""
    lines, out, i = text.split("\n") + [""], [], 0
    while i < len(lines):
        j = i + 1
        if lines[i] == "#[cfg(test)]" and not lines[j][:1].isspace():
            while lines[j].startswith("#[") or lines[j].endswith((",", "(")):
                j += 1  # stacked attributes, a signature over several lines
            if lines[j].endswith("{"):
                j = next((k for k in range(j, len(lines)) if lines[k] == "}"), j)
            i = j + 1
            continue
        out.append(lines[i])
        i += 1
    return "\n".join(out)


catalog = (conn_dir / "catalog.rs").read_text()
# ConnectorKind -> the module `make_connector_for` builds it from (first path segment).
arms = re.split(r"ConnectorKind::(\w+)\s*=>", re.search(r"fn make_connector_for\(.*?\n\}", catalog, re.S).group())[1:]
module_of = {}
for kind, code in zip(arms[::2], arms[1::2]):
    if m := re.search(r"Box::new\(\s*(?:crate::importers::)?(\w+)::", code):
        module_of[kind] = m.group(1)

storing = set()  # modules (x.rs or x/…) whose production code stores documents
for p in conn_dir.rglob("*.rs"):
    if not p.name.endswith("tests.rs") and "tests" not in p.relative_to(conn_dir).parts:
        if STORES.search(production(p.read_text(errors="ignore"))):
            storing.add(p.relative_to(conn_dir).parts[0].removesuffix(".rs"))

matrix = sync_docs.parse_matrix(catalog)
rows_of = {}  # module -> the matrix rows that stand for its documents
for e in matrix:
    rows_of.setdefault(module_of.get(e["kind"]), []).append(e)
    for module, name in DOCUMENT_SOURCE.items():
        if e["name"] == name:
            rows_of.setdefault(module, []).append(e)


def has_documents(module):
    return any("Documents" in e["capabilities"] for e in rows_of.get(module, []))


errors = []
for module in sorted(storing):
    if module in NO_DOCUMENTS_ROW:
        if has_documents(module):
            errors.append(f"{module}: Ausnahme nicht mehr noetig, die Zeile hat jetzt Capability::Documents")
    elif not has_documents(module):
        errors.append(f"{module}: speichert Dokumente, aber keine BANK_MATRIX-Zeile mit Capability::Documents")
for e in matrix:
    if (
        "Documents" in e["capabilities"]
        and e["name"] not in PORTAL_STATEMENT_ROWS
        and not any(e in rows_of.get(m, []) for m in storing)
    ):
        errors.append(f"{e['name']}: Capability::Documents, aber kein Modul speichert Dokumente")

if errors:
    print("FEHLER: Dokumentenspeicher und Capability::Documents passen nicht zusammen:\n  " + "\n  ".join(errors))
    sys.exit(1)

print("OK: Jeder Konnektor, der Dokumente speichert, hat eine BANK_MATRIX-Zeile mit Capability::Documents.")
PY

python3 - <<'PY'
import pathlib, re, sys

# "Alle Konten abrufen" shows a login fetched in its browser window as skipped unless the window
# reports the import: every sheet of `WebLoginContent` calls `webLoginImportedInSyncRun`.
STARTS_A_SYNC = {"WebLoginSheet"}  # Trade Republic: hands over the session, the sync itself reports
ui = pathlib.Path("GiroCrabApp/Sources/GiroCrabUI")
files = {p: p.read_text() for p in ui.rglob("*.swift")}
content = next(t for t in files.values() if "struct WebLoginContent: View" in t)
content = content[content.index("struct WebLoginContent: View"):].split("\n}\n")[0]
sheets = set(re.findall(r"(\w+Sheet)\(connection: c\)", content)) - STARTS_A_SYNC
silent = sorted(s for s in sheets if not any(
    f"struct {s}: View" in t and "webLoginImportedInSyncRun(" in t for t in files.values()))
if not sheets or silent:
    print("FEHLER: Portal-Fenster melden ihren Import nicht (webLoginImportedInSyncRun):", ", ".join(silent) or "keine gefunden")
    sys.exit(1)
print(f"OK: Alle {len(sheets)} Portal-Fenster melden ihren Import an den Sammelabruf.")
PY
