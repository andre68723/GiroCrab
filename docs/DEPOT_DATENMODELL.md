# Datenmodell der Wertpapierdepots

Stand: Schema 29. Regeln für Schemaänderungen: `docs/ARCHITECTURE.md`.

## Überblick

```
accounts (kind = 'brokerage')
  ├── holdings                 aktueller Bestand, bei jedem Abruf ersetzt
  │     └── holding_classifications   Klasse/Instrument je Position (Schritt 16)
  ├── security_transactions    Käufe, Verkäufe, Ausschüttungen, Gebühren, Steuern
  ├── depot_observations       gemeldete Werte von Depot und Positionen (Rohdaten)
  └── depot_values             Wert des Depots je Tag und Quelle (abgeleitet)

security_classifications       Nutzerwahl je Wertpapier (security_key), unabhängig vom Konto
security_symbols               Tickersymbol je ISIN (Schritt 76), unabhängig vom Konto
security_prices                Tageskurse je ISIN oder Kryptowährung und Quelle (Schritt 77), unabhängig vom Konto
```

Sachwerte (`kind` mit `assets::is_tangible`) haben ein eigenes Modell: `asset_items`, `asset_quantities`,
`asset_values`, `asset_prices`, `asset_price_fetch` (Schritt 13, `girocrab-core/src/assets.rs`).

Crypto-Bestände (#1836, Schritt 46, `girocrab-core/src/crypto.rs`) sind Depots ohne Bankzugang
(`external_ref = 'crypto-<uuid>'`). Ihre Positionen führt der Nutzer in `crypto_positions` (Kürzel, Stückzahl,
Einstandskurs pro Stück in EUR, seit Schritt 55 ungerundet in `purchase_price_eur`; der Gewinn/Verlust steht in
`holdings.profit_loss_purchase_cents`; Abgleich zwischen Geräten über `uuid`, die neueste Änderung gewinnt), den
zuletzt abgerufenen EUR-Kurs je Kürzel in `crypto_prices`. Nach jeder Änderung durch den Nutzer und jedem
Kursabruf schreibt `crypto::materialize` sie wie ein Abruf in `holdings` (ISIN leer, Kürzel als WKN,
`direct_crypto = 1`), in den Saldo und in `depot_observations`; ein Kursabruf verzeichnet nur Kürzel mit neuem
Kurs. Eine gespeicherte Position erhält mindestens den größten `changed_ms` ihres Kürzels im Bestand + 1, damit
auch eine Löschung mit vorgehender Geräteuhr sie nicht verdeckt. Beim Abgleich baut `crypto::merge_attached` über
`materialize` für Depots mit geänderten Positionen oder Kursen `holdings` und Saldo neu auf, ohne eine eigene
Beobachtung zu erzeugen; bei unveränderten Depots bleiben Bestand und Saldo bestehen. Bereits vorhandene
Beobachtungen zugeordneter Konten übernimmt `depot_values::merge_attached` aus dem anderen Tresor. Fehlt einem
Kürzel der Kurs, entsteht kein Depotwert, und der Wertverlauf schreibt die
letzte Summe nicht fort (der Saldoverlauf behält sie, ohne sie als bewertet zu zählen).

## Tabellen

### `holdings` (Basis, Schritt 14 ergänzt Spalten)
Positionen eines Depots **zum Zeitpunkt des letzten Abrufs**.
- Schlüssel: `id`; `account_id` verweist auf `accounts` (`ON DELETE CASCADE`).
- Kennung: `isin`, `wkn` (leer = unbekannt), `name`.
- Zahlen: `quantity` (REAL), `current_price_cents`, `purchase_price_cents`, `value_cents` (alle in Cent der
  Kontowährung). Ab Schritt 14 zusätzlich `prev_day_price_cents`, `prev_day_value_cents`,
  `profit_loss_purchase_cents`/`_rel`, `profit_loss_prev_day_cents`/`_rel` (jeweils NULL = nicht geliefert) und
  `custody_type`.
- **Wird bei jedem Abruf vollständig ersetzt** (`connectors/persist.rs`, ebenso beim Import). Es gibt
  keine Historie, und die Zeilen-ID ist nicht stabil. Beziehungen auf eine Position laufen deshalb über ISIN oder
  `security_key`, nicht über `holdings.id`.
- Gehört nicht zum Tresor-Abgleich (`vault/merge.rs` übernimmt sie nicht); jedes Gerät holt sie selbst.

### `security_transactions` (Schritt 14)
Umsätze eines Depots, getrennt von den Geldbuchungen (`transactions`).
- Eindeutig je Depot: `UNIQUE(account_id, external_id)`.
- `booking_date`, `settlement_date`, `isin`, `wkn`, `name`.
- `direction`: `buy | sell | dividend | fee | tax | tax_refund | other` (`tax_refund`: Steuererstattung,
  positiver Wert, nicht in Kostensummen).
- `quantity`, `price_cents`, `currency`, `value_cents`, `fees_cents`, `taxes_cents`, `accrued_interest_cents`,
  `fx_rate` (NULL = keine Fremdwährung), `booking_text`.
- `cash_transaction_id` verweist (`ON DELETE SET NULL`) auf die zugehörige Geldbuchung (`link_cash_bookings`).
- **Aus einer Kontobuchung abgeleitete Ausschüttungen** (`external_id` beginnt mit `ertrag:`): Manche Banken melden
  eine Ausschüttung nur als Gutschrift auf dem Verrechnungskonto. `connectors/distribution_credits.rs` liest sie bei
  jedem Abruf aus allen gespeicherten Buchungen des Zugangs, bisher nur für comdirect (REST und FinTS). Regeln gibt es
  nur für Banken mit belegtem Wortlaut. Die Kennung besteht aus WKN, Ertragstag, Nettobetrag, Währung und einem
  Fingerabdruck des Verrechnungskontos (`sync_merge::account_mark`, aus der IBAN gebildet, ohne sie zu nennen). Sie
  ist deshalb bei jedem Abrufweg und auf jedem Gerät gleich. Wird die IBAN erst später bekannt, geht die Zeile mit
  ihrem Depot auf die neue Kennung über. Zwei gleiche Gutschriften auf demselben Konto zählen als eine. Bleibt offen,
  zu welchem Depot die Zahlung gehört, entsteht keine Zeile. Hat der Zugang mehrere Depots, muss die genannte
  Stückzahl zum Ertragstag dort belegt sein: durch vollständige Umsätze oder durch einen Bestand, der höchstens 14
  Tage entfernt gemeldet wurde, ohne Umsatz des Wertpapiers dazwischen. Eine vorhandene Ausschüttung mit gleichem
  Wertpapier, Nettobetrag und Tag geht vor und wird mit der Gutschrift verknüpft.
- **Aus Kontobuchungen abgeleitete Aktivitäten von quirion** (`external_id` beginnt mit `umsatz:`): Käufe, Verkäufe,
  Ausschüttungen, Steuern und Honorar, siehe `docs/quirion-connector.md`.
- **Aus Wiederanlagen abgeleitete Ausschüttungen von FNZ** (`external_id` endet auf `:ertrag`): Der Kauf bleibt, die
  Ausschüttung steht daneben, siehe `docs/fnz-connector.md`.
- **Aus Belegen übernommene Aktivitäten der DKB** (`external_id` beginnt mit `beleg:`): FinTS liefert dort nur Bestände,
  Käufe und Erträge stehen nur in den PDF-Abrechnungen. `connectors/depot_documents.rs` liest jeden Beleg einmal
  (Einstellung `doc.depot_activity.<Beleg>`, geht mit dem Beleg) und macht daraus einen Vorschlag. Erst die Freigabe
  schreibt eine Zeile (`approve_security_drafts`); ein verworfener Vorschlag steht als gelöschte Zeile, damit die
  Entscheidung andere Geräte erreicht. `undo_security_draft_approval` löscht die Zeile wieder, löst ihre Kontobuchung
  und bietet den Vorschlag auf diesem Gerät erneut an; andere Geräte sehen ihn als verworfen.
  Gelesen werden Käufe von Stücken, Fonds-Ausschüttungen und Dividenden (auch nach § 27 KStG), und nur, wenn alle
  Angaben da sind und die Beträge aufgehen. Verkäufe, Anleihen und Sammelabrechnungen ergeben keinen Vorschlag.
  Die Depotnummer im Beleg muss genau ein Depot treffen. Was die Bank schon
  als Aktivität führt, wird nicht vorgeschlagen; verglichen werden ISIN, Richtung, Tag und Betrag (brutto oder netto).
  Der Vergleich gilt nur vor der Freigabe: Für die DKB schreibt heute kein anderer Weg Aktivitäten. Ein Konnektor, der
  sie dort künftig liefert, muss bereits übernommene Zeilen (`beleg:`) selbst ablösen.
  Nennen zwei Quellen mit verschiedenen Nummern einen Ertrag desselben Wertpapiers am selben Tag, gibt es keinen
  Vorschlag: Der zweite Beleg kann eine Neuabrechnung sein. Käufe behalten ihre Auftragsnummer und sind nicht betroffen.
  Belege, die der Abgleich bringt, liest jedes Gerät gleich danach selbst.
  Ein Parser liefert `Told`: eine Liste von Umsätzen und die Nummern stornierter Abrechnungen. Jeder Umsatz ist ein eigener
  Vorschlag und wird über seine `external_id` einzeln entschieden. Steht eine Nummer in einem Beleg mehrfach
  (Teilausführungen), heißen sie `beleg:<Bank>:<Nummer>`, `beleg:<Bank>/2:<Nummer>` und so weiter. Nennen zwei Belege dazu
  Verschiedenes, gibt es für sie keinen Vorschlag. Ein Storno nimmt alle offenen Vorschläge der Nummer im genannten Depot
  weg, gleich welcher Beleg zuerst gelesen wird. Übernommene Aktivitäten ändert es nicht; einen Hinweis darauf zeigt die
  App noch nicht. Der DKB-Parser meldet weder Teilausführungen noch Stornos, weil ihr Aufbau nicht bekannt ist.
- **Trade Republic**: Die Richtung kommt aus dem Ereignis der Umsatzzeile, nicht aus dem Namen des Wertpapiers.
  `trade_republic::repair_directions` berichtigt ältere Zeilen aus `booking_text`.
- Alle Ableitungen und die Berichtigung laufen bei jedem Abruf und einmal je Regelstand beim Öffnen oder Wiederherstellen des
  Tresors (`connectors::derive_stored_activities`, Einstellung `activities.version`); beim Öffnen nur die Regeln, die
  neuer sind als der gespeicherte Stand.
- Endet `booking_text` mit „ (netto)“ (`NET_ONLY_SUFFIX`), nennt die Bank nur den ausgezahlten Betrag: `value_cents`
  ist dann netto, Brutto und Steuer sind unbekannt.
- Abgleich: `changed_ms` (neuester Stand gewinnt), `deleted_ms` als weiches Löschen. Indizes auf
  `(account_id, booking_date, deleted_ms)` und `(isin, deleted_ms)`.
- Aus ihr lässt sich die **Menge zu einem Tag** zurückrechnen (Käufe/Verkäufe), soweit der Umsatzverlauf reicht.

### Klassifizierung (Schritt 16)
`security_classifications(security_key, asset_class_override, instrument_override, …_ms)` hält die Nutzerwahl
je Wertpapier, `holding_classifications(holding_id, asset_class, instrument, direct_crypto)` das berechnete Ergebnis
je Position. Details: `docs/asset-classification.md`.
`security_key` ist der **gemeinsame Schlüssel eines Wertpapiers** und wird für alles verwendet, was sich auf ein
Wertpapier statt auf eine Position bezieht.

### Depotwert aus dem Konto
`accounts.balance_cents` und `balance_date` tragen den vom Anbieter gemeldeten Depotwert und sein Stichtag. Das ist der
aktuelle Gesamtwert des Kontos. Die historischen Werte stehen getrennt davon in `depot_observations` / `depot_values`.

## Wer schreibt und wer liest

| Daten | Schreibt | Liest |
|---|---|---|
| `holdings` | `connectors/persist.rs` (`store_fetch`), Datenbank-Importer (`importers/`) | Depotansicht, Vermögen, Klassifizierung |
| `security_transactions` | `connectors/persist.rs` (`security_transactions::upsert` beim Abruf), `connectors/distribution_credits.rs`, `connectors/quirion/activities.rs`, `connectors/fnz/reinvestments.rs`, `connectors/depot_documents.rs` (nach Freigabe); ein Import schreibt keine Umsätze | Aktivitäten im Depot, Kennzahlen |
| `security_classifications` | `set_asset_class_override`, `set_instrument_override` (Kontextmenü) | Zusammensetzung (`classified_assets`) |

## Tickersymbole (`security_symbols`, Schritt 76)

`security_symbols(isin, symbol, exchange, currency, source, changed_ms)`, Schlüssel `isin`: je Wertpapier ein Symbol, für
alle Depots des Tresors. Ein Abruf ersetzt Positionen, diese Tabelle fasst er nicht an. Von Hand eingetragene Symbole haben
`source = user`; `exchange` und `currency` bleiben dabei leer. Ein entferntes Symbol steht als leerer `symbol` in der Zeile,
damit das Entfernen die anderen Geräte erreicht. Beim Abgleich gewinnt je ISIN die neuere Änderung (`changed_ms`); bei gleicher Zeitmarke entscheiden Symbol, Quelle, Börse
und Währung (der größere Wert), ein Entfernen verliert also den Gleichstand.
Pflege: „Stammdaten bearbeiten“. Sachwerte und direkt gehaltene Coins haben kein Symbol.

„Ermitteln“ (`security_symbols/lookup.rs`, nur auf Klick): OpenFIGI nennt die Börsenplätze zur ISIN, Ticker plus
Börsen-Suffix ergibt das Symbol, und der Chart bei Yahoo Finance muss die Währung der Position bestätigen (höchstens zwei
Anfragen). Sonst fragt die App die Yahoo-Suche (höchstens drei weitere Anfragen); dort zählt nur ein Treffer, dessen Name
dieselben unterscheidenden Wörter hat wie der der Position. Weiterleitungen und Wiederholungen sind abgeschaltet. Verlangt wird die Währung der
angeklickten Position (Handelswährung, sonst Kontowährung); ist keine bekannt, wird nichts angefragt. Der Treffer ist ein
Vorschlag im Feld, bei belegtem Feld erst nach Rückfrage. Erst „Speichern“ schreibt ihn (`source = auto` mit Börse und
Währung); ein inzwischen von Hand geändertes oder entferntes Symbol bleibt. Gesendet werden die ISIN und die gefundenen
Ticker, nie Namen, Beträge oder Bestände.

## Tageskurse eines Wertpapiers (`security_prices`, Schritt 77)

Kurse sind andere Daten als der Wertverlauf unten und füllen dessen Lücken nicht: [ADR 0015](adr/0015-price-series-vs-value-history.md).
Gespeichert werden Kurse aus einem **manuellen** Import je Position und von Hand eingetragene. Nur für Kryptowährungen lädt die App
Tageskurse nach, und nur auf Klick (unten).

- **Tabelle:** `security_prices(key, date, price_micros, currency, source, units_date, imported_ms)`, Schlüssel
  `(key, date, source)`. `key` ist die ISIN, bei Kryptowährungen `crypto:<Kürzel>` (vier behalten ihre ISIN, unten); `price_micros` ist der Kurs in Millionstel der Währungseinheit, `units_date` der Tag, in
  dessen Stückelung der Kurs gilt (Chart-Antwort: `meta.regularMarketTime`; CSV: leer). Zehn Jahre Tageskurse eines Wertpapiers
  brauchen etwa 180 kB.
- **Quellen und Vorrang** je Tag: `manual` > `import` > `service` > `bank`. Der Dateiimport schreibt `import`,
  ein von Hand eingetragener Kurs (`edit.rs`) `manual`; er gilt deshalb auch nach dem nächsten Import weiter.
  Bankkurse stehen am Ende, weil sie nach einem Split nicht umgerechnet werden.
- **Korrigieren und löschen:** Ein erneuter Import ersetzt den Kurs des Tages in seiner Quelle. Löschen in
  der App betrifft alle gespeicherten Kurse des Tages, auch den von Hand eingetragenen; „Alle importierten Kurse löschen“
  (`delete_imported_prices`) nur die der Quelle `import`, „Alle nachgeladenen Kurse löschen“ (`delete_loaded_prices`) nur die der Quelle `service`. Ein gelöschter Kurs bleibt als
  Zeile mit `price_micros = 0`, damit die Löschung andere Geräte erreicht. Im Abgleich gewinnt der neuere `imported_ms`, bei
  Gleichstand der größere Kurs, dann Währung und `units_date`. Grenzen davon: Geht die Uhr eines Geräts vor, kann dessen älterer
  Kurs eine spätere Löschung auf einem anderen Gerät überstimmen; und gelöscht wird je Quelle:
  Kannte das löschende Gerät für den Tag noch keinen Kurs einer Quelle, etwa eine Korrektur von Hand oder einen nachgeladenen
  Kurs, bleibt dieser erhalten. Kannte es einen älteren Stand derselben Quelle, gewinnt die Löschung, wenn sie neuer ist.
- **Bestätigter Umfang:** Beim Ersetzen der Reihe und beim Löschen aller importierten oder aller nachgeladenen Kurse gibt die App mit, was die Rückfrage
  gezählt hat: die Tage, deren Kurs dieser Quelle wegfällt. Sind es inzwischen andere, etwa nach einem Abgleich, schreibt der Core
  nichts, und die App zeigt den neuen Umfang. Geprüft werden nur diese Tage: Ein inzwischen abgeglichener Kurs eines anderen
  Tages wird beim Übernehmen durch den Kurs der Datei ersetzt.
- **CSV** (`security_prices/csv.rs`): `Datum;Kurs(;Währung)` oder die Historie eines Kursportals (`Close` zählt, nicht `Adj Close`).
  `a/b/JJJJ` wird nur gelesen, wenn die Datei Tag oder Monat beweist. Ob `1.234` Tausender enthält, entscheiden die übrigen Kurse
  der Datei; geben sie keinen Hinweis, wird die Datei abgelehnt.
- **Chart-Antwort** (`chart_json.rs`, als Datei gesichertes JSON): nur mit `dataGranularity` = `1d`; es gilt der Tag an der Börse
  (`exchangeTimezoneName`, sonst wird die Datei abgelehnt). `GBp`, `ZAc` und
  `ILA` werden in die Hauptwährung umgerechnet. Der letzte Kurs kann von einem noch offenen Handelstag stammen; der nächste Import
  ersetzt ihn.
- **Währung:** aus der Datei oder vom Nutzer gewählt, nie geraten und nie umgerechnet (#569). Weicht sie von der Währung der
  Position ab, meldet die Vorschau das; der Import bleibt möglich.
- **Aktiensplits:** Kursportale rechnen alte Kurse nach einem Split um. Weichen alle gemeinsamen Tage (mindestens zwei) um denselben
  Faktor von 1,4 oder mehr ab, lehnt der Import die Datei ab und die Vorschau meldet `other_units`. Mit `replacing` ersetzt sie
  die ganze importierte Reihe; Tage ohne Kurs in der Datei werden gelöscht, deshalb darf sie dafür keine fehlerhaften Zeilen
  enthalten (`faulty` in der Vorschau sagt das vorab). Kurse der Quelle `manual` bleiben.
- **Symbol:** Die Vorschau nennt das Symbol der Datei zum Vergleich, gespeichert wird es nicht.
- **Kursreihe** (`security_prices/series.rs`, `Vault::security_price_series`): je Tag und Währung höchstens ein Kurs. Ein
  gespeicherter Kurs gewinnt. Vor dem ersten und nach dem letzten importierten Kurs derselben Währung
  ergänzen Bankkurse (`bank`) die Tage, dazwischen nicht: Portale rechnen alte Kurse nach einem Split um, die Bank nicht. Ein
  Kurs der Quelle `manual` oder `service` (nur Kryptowährungen, ohne Splits) verdrängt den Bankkurs nur an seinem Tag. Bankkurs = Wert ÷ Stückzahl der Position aus
  `depot_observations`, nur Abrufe mit Stückzahl, bei mehreren am Tag der letzte. Bankkurse werden bei jeder Abfrage berechnet
  und nicht in `security_prices` gespeichert. Gelöschte Konten zählen nicht, Tage ohne Kurs fehlen in der Reihe.
- **Käufe und Verkäufe** (`Vault::security_trade_marks`) gehören nicht zur Reihe: je Tag, Richtung und Währung eine Marke mit dem
  Durchschnittskurs (Bruttowert ÷ Stückzahl) über alle Depots.
- **Kryptowährungen** (`security_prices/coins.rs`): Der Schlüssel `crypto:BTC` gilt gemeinsam für den eigenen Bestand
  (`name:btc`), Wallets (`name:bitcoin`) und Krypto in gemischten Depots. `Vault::security_price_key` ermittelt ihn aus Konto und
  Position. Die Beobachtungen der Depots bleiben unverändert, verbunden wird erst beim Lesen (`Scope`).
  - *Speicherschlüssel* (`storage_keys`): Für BTC, ETH, SOL und XRP ist je eine ISIN bestätigt. Ihre Kurse stehen in der Tabelle
    weiter unter dieser ISIN, auch neue, damit ältere App-Versionen sie lesen und Änderungen und Löschungen dort ankommen. Gelesen
    werden ISIN und Kürzel als eine Reihe; je Tag und Quelle zählt der neuere Stand, auch eine Löschung (`CURRENT`). Jede Änderung
    ist neuer als beide Stände. Beim Öffnen wird nichts umgeschrieben. Alle anderen stehen unter `crypto:<Kürzel>`.
  - *Zuordnung* (`positions`): Eine gehaltene Position ist ein Coin, wenn die Quelle sie so meldet und ein Kürzel nennt. Käufe und
    Verkäufe ohne ISIN zählen nur, wenn Kürzel **und** Name zu dieser Position im selben Depot passen; eine Aktie mit gleichem
    Kürzel bleibt so draußen. Keinen Schlüssel, also auch keinen Import und kein Nachladen, gibt es bei Mehrdeutigkeit: wenn
    derselbe Name im Depot auch für eine andere Position steht, oder wenn Quellen dasselbe Kürzel verschieden benannten
    Positionen geben. Bei sieben verbreiteten Coins entscheidet der übliche Name.
    Eine Zeile für mehrere Depots („Vermögen“) ist nur ein Coin, wenn alle Depots denselben melden, auch unter verschiedenen Namen.
  - *Verkauft*: Eine Position ohne ISIN nennt dann kein Kürzel mehr. Bekannt bleibt sie im eigenen Bestand (der Name ist das
    Kürzel) und in Bitcoin- und Ethereum-Wallets, in gemischten Depots nicht.
  - *Grenzen*: Verglichen werden die heutigen Bestände. Folgt im selben Depot auf einen verkauften Coin ein anderer mit gleichem
    Kürzel, übernimmt er dessen Kursreihe. Umsätze einer verkauften Aktie ohne ISIN, die Name und Kürzel mit einem Coin des
    Depots teilt, erscheinen als dessen Marken. In beiden Fällen nennt keine Quelle ein Merkmal, das sie unterscheidet.
- **Fehlende Kurse nachladen** (`security_prices/load.rs`, `Vault::load_missing_prices`): holt je Tag ohne gespeicherten Kurs den
  Euro-Kurs, vom Beginn der Position (mindestens ein Jahr) bis gestern, neueste zuerst, höchstens 1.000 Tage je Klick. Quelle ist
  dieselbe wie bei „Kurse aktualisieren“; die Anfrage nennt nur Kürzel und Tag. Gespeichert wird mit `service`, Importe und
  Kurse von Hand gehen vor. Der erste Lauf endet, sobald ein ganzer Block aus 40 abgefragten Tagen ohne Kurs bleibt; ältere Tage gelten
  als offen, nicht als „ohne Kurs“. Der nächste Klick macht dort weiter, wo der Lauf endete (`continue_before`), ohne diese
  Abbruchregel, damit Tage ohne Kurs keine älteren verdrängen; gemerkt wird die Stelle nur, solange das Fenster offen ist. Ein Kurs unter einem
  Millionstel Euro wird nicht gespeichert. Depotwerte entstehen daraus nicht.
  Der Lauf endet beim Sperren, beim Wechsel des Tresors, bei einer Wiederherstellung und beim Schließen des Fensters
  (`cancel_price_load`): Danach beginnt keine neue Gruppe von Anfragen; höchstens acht,
  die schon geprüft oder unterwegs sind, enden ungenutzt, ein Eintrag im Abrufprotokoll entfällt. Fertige Blöcke von 40 Tagen bleiben, auch einer, dessen Speichern schon
  begonnen hatte. Geprüft wird vor jeder Anfrage und vor dem Schreiben mit gehaltener Verbindung. „Alle nachgeladenen
  Kurse löschen“ beendet einen laufenden Lauf ebenso; kommt eine Löschung während des Laufs aus dem Abgleich, bevor der Block des
  Tages gespeichert ist, bleibt der Tag offen, bis der Nutzer erneut nachlädt. War er schon gespeichert, gilt die Regel oben: Eine
  Löschung wirkt nur auf Quellen, die das andere Gerät kannte. Eine Wiederherstellung ersetzt auch die fertigen Blöcke durch den Stand der Sicherung.

## Wertverlauf eines Depots (`depot_observations` → `depot_values`, Schritt 28)

**Umfang:** Gespeichert werden die **Werte** von Depots und ihren Positionen, so wie eine Quelle sie gemeldet hat:
keine Kurse je Stück (außer Menge und Kurs eines Abrufs), keine berechneten Werte. Ein Depot hat keine Buchungen, über
die man den Wert zurückrechnen könnte, und die angebundenen Banken melden nur den aktuellen Wert. Der Verlauf entsteht
deshalb aus Punkten: je Abruf der gemeldete Depotwert mit seinem Stichtag, dazu die Historie eines Datenbank-Imports.
Eine automatische Kursquelle gibt es nicht und ist nicht geplant (ein Verlauf aus Kursen bräuchte Kursserien je Handelsplatz und
Währung, die Menge je Tag und eine Weitergabe von Kennungen an Dritte; Ausnahme: das Nachladen von Krypto-Kursen, unten).

Zwei Schichten (`girocrab-core/src/depot_values.rs`, `depot_values/`):

```
accounts (kind = 'brokerage')
  └── depot_observations   was ein Abruf oder Import geliefert hat (Rohdaten, abgeglichen)
        └── depot_values   je Depot, Tag und Quelle ein Wert (abgeleitet, je Gerät)
```

### `depot_observations` (Rohdaten)

```
depot_observations(
  account_id   INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  kind         TEXT    NOT NULL,             -- total | position
  position     TEXT    NOT NULL DEFAULT '',  -- '' (total) | ISIN | 'cash' | 'name:<normalisiert>'
  currency     TEXT    NOT NULL,
  source       TEXT    NOT NULL,             -- fetch | import
  value_date   TEXT    NOT NULL,             -- YYYY-MM-DD, Bewertungstag der Bank
  observed_ms  INTEGER NOT NULL,             -- Abrufzeit; Import: Zeitstempel der Quelle
  source_ref   TEXT    NOT NULL DEFAULT '',  -- Import: Zeile der Position in der Quelle
  date_assumed INTEGER NOT NULL DEFAULT 0,   -- 1 = kein Bewertungstag, der Abruftag
  value_cents  INTEGER NOT NULL,
  confirmed    INTEGER NOT NULL DEFAULT 0,   -- 1 = Bestand geliefert: eine 0 ist echt
  quantity     REAL,                         -- nur Abruf
  price_cents  INTEGER,                      -- nur Abruf
  name         TEXT    NOT NULL DEFAULT '',  -- Name der Position zu diesem Zeitpunkt
  PRIMARY KEY (account_id, kind, position, currency, source, value_date, observed_ms, source_ref)
) WITHOUT ROWID;
```

- Eine Zeile ist ein Wert, den eine Quelle gemeldet hat: der Depotwert (`total`) oder eine Position. Zeilen werden
  **nie geändert**. Der Tresor-Abgleich vereinigt sie (`INSERT OR IGNORE` je Konto), danach wird `depot_values` der
  betroffenen Depots neu abgeleitet.
- Die Tabelle liegt in der Reihenfolge, in der sie gelesen wird (eine Reihe nach Quelle, Tag und Zeit): eine Reihe
  und alle Positionen eines Depots sind je ein Bereich.
- Positionen werden über ihren Schlüssel gefunden (ISIN, `cash` für die Liquidität im Depot, sonst
  `name:<normalisierter Name>`), nicht über `holdings.id`: verkaufte Positionen behalten ihren Verlauf.
- **Abruf** (`observations::record_fetch`, aus `connectors/persist.rs` nach allen Saldo-Änderungen): der Kontostand als
  Depotwert (0 neben Positionen = deren Summe) und jede Position, in der Kontowährung. Geschrieben wird nur bei einer
  Änderung gegenüber der letzten Abruf-Zeile oder an einem neuen Bewertungstag. Kam der Bestand (auch ein leerer), ist
  eine 0 bestätigt, und eine Position des bisherigen Bestands, die fehlt, bekommt eine 0 (Verkauf), sofern ihr letzter
  Wert von einem Abruf stammt: eine Position, die nur ein Import kennt, schließt der Abruf nicht. Ist der Kontostand als
  unbekannt markiert, entstehen nur die Positionen (mit dem Abruftag) und kein Depotwert. Bewertungstag:
  `accounts.balance_date`, bei fehlendem, ungültigem oder künftigem Datum der Abruftag (`date_assumed`).
- Positionsschlüssel: eine gültige ISIN (`normalized_isin`), sonst `cash` oder der normalisierte Name.
- Wird ein importiertes Konto mit dem Bankkonto zusammengeführt (Zwilling) oder ein doppeltes Konto aufgelöst, ziehen
  seine Beobachtungen mit (`depot_values::move_account`). Ändert sich die Kontoart, wird `depot_values` neu abgeleitet.
- **Import** (`observations::record_import`, Datenbank-Import `portfolio_chart`): je Tag der Depotwert und der Wert
  jeder Position, verkaufte eingeschlossen, unverändert mit eigener Währung und Quellzeile. Nullwerte gelten als
  bestätigt. Ein zweiter Lauf fügt nichts hinzu.

### `depot_values` (abgeleitet)

```
depot_values(
  account_id  INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  value_date  TEXT    NOT NULL,                    -- YYYY-MM-DD
  source      TEXT    NOT NULL DEFAULT 'fetch',    -- fetch | import | prices
  quality     TEXT    NOT NULL DEFAULT 'observed', -- observed | reconstructed | estimated
  value_cents INTEGER NOT NULL,
  observed_ms INTEGER NOT NULL DEFAULT 0,          -- die Beobachtung, aus der der Wert stammt
  PRIMARY KEY (account_id, value_date, source)
) WITHOUT ROWID;
```

- Nur Depotwerte, nicht abgeglichen: `depot_values::rebuild` leitet sie nach einem Abruf (nur dieser Tag), einem
  Import und einem Tresor-Abgleich (ganze Depots) aus `depot_observations` ab.
- **Regeln je Tag und Quelle** (`observations::day_values`, dieselben für die Reihen einzelner Positionen):
  - `fetch`: die letzte Beobachtung des Tages; eine 0 nur, wenn sie bestätigt ist.
  - `import`: der größte Wert ungleich 0 des Tages (eine Quelle kann eine ISIN in mehreren Zeilen führen, etwa nach
    Verkauf und Neukauf); eine 0 nur nach einem Wert und nur die erste einer Folge (ein geschlossenes Depot meldet
    weiter 0).
  - Werte in einer anderen Währung als der des Depots bleiben draußen.
- `prices` mit der Güte `estimated` entsteht nur durch das Nachladen eines Krypto-Depots (unten); `reconstructed` ist
  weiter reserviert, sonst entsteht `observed`. Mehrere Quellen für denselben Tag liegen nebeneinander. Angezeigt wird je Tag die beste: erst nach Güte,
  dann `fetch` vor `import` vor `prices`.
- Ein weiches Löschen eines Imports (damit andere Geräte ihn nicht zurückbringen) gibt es noch nicht.

**Regeln der Reihe** (`depot_values::series`, `Vault::depot_value_history`)
- Vor dem ersten Punkt eines Depots ist sein Wert **unbekannt**: nicht 0 und nicht der erste Wert.
- Ein **bestätigter Nullwert** (Depot vollständig verkauft) ist ein Punkt und zählt als abgedeckt. Eine 0 ohne
  Bestätigung (die Bank hat den Bestand nicht geliefert) hinterlässt keinen Punkt.
- Bekannte Werte gelten vorwärts weiter, es wird nicht interpoliert.
- Je Tag liefert die Abfrage `covered_depots` und `total_depots` (`DepotValuePoint`). Die Abdeckung wird je Tag
  berechnet, nicht gespeichert: archivierte Depots (sofern nicht über den Kontoschalter oder eine Gruppe aus den
  Gesamtsummen ausgeschlossen, `Account.in_history`) zählen bis zum Vortag ihres Archivierungsdatums mit und fallen ab
  dem Archivierungsdatum aus Summe und `total_depots` heraus (#2781), damit heute kein falscher Teilsummen-Hinweis
  entsteht. Die Reihe beginnt am ersten Tag, an dem mindestens ein Depot einen Wert hat; Tage ohne abgedecktes Depot
  (`covered_depots == 0`) werden in Mehr-Depot-Summen ausgelassen. Eine Summe über mehrere Depots ist eine Teilsumme,
  solange nicht alle an diesem Tag aktiven Depots abgedeckt sind („2 von 3 Depots“); wo sich die Depotzahl ändert
  oder Tage ausgelassen sind, bricht die Linie ab und es wird kein Wertzuwachs über die Grenze berechnet. Dasselbe
  gilt bei gleicher Zahl, wenn andere Depots hinter der Summe stehen als am Punkt davor (ein Depot verliert seinen
  Wert, ein anderes bekommt seinen ersten): `coverage_changed` am Punkt zeigt das an, außer beide Tage sind voll
  abgedeckt (ein archiviertes Depot scheidet aus). Summiert werden nur Depots in EUR.
- Der Wert ist der gemeldete Depotwert und **keine Rendite**: Käufe, Verkäufe und Übertragungen verändern ihn.

**Wer liest**
- `Vault::depot_value_history(account_ids, days)`: Diagramm der Depotansicht und von Vermögen › Wertpapiere
  (`DepotValueChart`, zugeschnitten auf den Zeitraum durch `DepotValueHistory`). Mehrere Depots: nur EUR, das
  Diagramm nennt ausgelassene Depots in anderer Währung; ein einzelnes Depot in seiner Währung.
- `balance_history` (Gesamtverlauf ohne Teilsummen-Hinweis) nimmt die Depotwerte direkt. Vor seinem ersten Wert läuft
  ein Depot über seine eigenen Buchungen von diesem Wert zurück (ohne Buchungen bleibt es bei ihm), damit es nicht als
  Zuwachs in die Summe springt.
- `Vault::depot_value_positions(account_id)`: Positionen mit Verlauf, verkaufte eingeschlossen (`held`), mit erstem und
  letztem Tag. `Vault::position_value_history(account_id, position)`: Tageswert einer Position aus `depot_observations`
  ab ihrem ersten Wert, bis heute oder bis zum Verkauf. Eine Reihe in anderer Währung wird in ihrer eigenen gezeigt. Die
  Apple-App zeigt je Position statt dessen den Kursverlauf (`PriceHistorySheet`, ADR 0015), Linux und Windows noch diesen Wert.

**Datenlage** (`Vault::depot_history_coverage(account_ids)`, `depot_values/coverage.rs`): welche Tage ein Depot und jede
Position als Wert haben, als Abschnitte (`spans`) und Lücken (`gaps`), nicht als Tagespunkte. Reine Leseabfrage auf
`depot_values` (Depotwert je Quelle), `depot_observations` (angenommene Tage, andere Währungen) und
`positions::positions_with_days` (Positionen), ohne Schema. Je Depot: Abschnitte und Lücken je Quelle (`fetch`,
`import`) und über beide zusammen, `assumed_days` (Datum = Abruftag), `overlap_days` (Tag in beiden Quellen),
`foreign_currencies` (Werte in anderer Währung, nicht in der Summe), Positionen mit Verlauf (`held`, `sold`,
`foreign_currency`) und gehaltene Positionen ohne Verlauf.
- **Lückenregel** (nur im Kern): zwischen zwei Tagen mit Wert eine Folge fehlender Tage mit mindestens **2 Werktagen in
  Folge**; ein Wochenende unterbricht die Folge nicht und zählt nicht. Krypto-Depots (Konto aus dem Krypto-Bestand oder
  alle Positionen direkt gehalten): **jeder fehlende Kalendertag** (Krypto handelt täglich; Werte entstehen nur beim Aktualisieren der Kurse). Vor dem ersten und nach dem letzten Tag keine Lücke; ein letzter
  Tag älter als drei Werktage (Krypto: Tage) setzt `stale`. Feiertage kennt die Regel nicht (sie zählen als Werktage).
- Sonderfälle: ein bestätigter Wert 0 ist ein Tag (verkauft), eine unbestätigte 0 hinterlässt keinen; `date_assumed`
  zählt als Tag und wird ausgewiesen; ein Depot ohne Beobachtungen ist `balance_only`.

**Berechnete Depotwerte** (`Vault::backfill_crypto_history(account_id)`, `crypto/backfill.rs`): Nur noch die Linux-App bietet das
an; die Mac-App lädt stattdessen Kurse im Kursverlauf nach ([ADR 0015](adr/0015-price-series-vs-value-history.md)). Früher
berechnete Werte bleiben. Eine Kursquelle für
Verläufe bleibt ausgeschlossen, außer für Krypto-Depots in Euro: dort holt die Funktion für die Lücken der Datenlage
(neueste zuerst, höchstens 60 Tage je Lauf) den Tageskurs jedes gehaltenen Kürzels (`/v2/prices/<TICKER>-EUR/spot?date=`,
dieselbe Quelle wie „Kurse aktualisieren“; die Anfrage nennt nur Kürzel und Tag, nie Mengen) und berechnet den Depotwert
als Summe aus **heutiger Menge × Tageskurs**. Gespeichert wird je Tag eine Beobachtung `source = 'prices'` (Zeitstempel
= Mittag des Tages, ein zweiter Lauf fügt nichts hinzu), abgeleitet als `depot_values.quality = 'estimated'`. Ein
abgerufener oder importierter Wert desselben Tages gewinnt immer (`series` sortiert nach Güte). Ein Tag ohne Kurs für
alle Kürzel bleibt offen. Mengenänderungen der Vergangenheit sind nicht bekannt: der Wert ist ein Näherungswert (echter Kurs, angenommene Menge) und wird in
der Datenlage als „Berechnet“ getrennt gezeigt. Positionsverläufe entstehen so nicht.

**Demo** (`--demo-seed`): Das Welt-Depot hat ein Jahr lückenloser Abruf-Werte mit Positionen und einer vor 60 Tagen
verkauften Position, einer drei Wochen nicht gemeldeten Position und einer importierten Reihe in USD, das Einzeltitel-Depot
beginnt erst vor 120 Tagen (Teilsumme in der Summe, eine Position ohne Verlauf), das Krypto-Depot hat wenige Lücken von ein
bis sieben Tagen und eine ältere importierte Strecke, an deren Überlappung der Abruf gewinnt. Die Abrufe von Welt- und Einzeltitel-Depot nennen auch die Stückzahl, daraus
entstehen die Bankkurse des Kursverlaufs. Für Kryptowährungen lädt die Demo erfundene Kurse nach, passend zu Bestand und Käufen,
ohne Netzwerk.
