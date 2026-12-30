# Depot-, Sachwerte- und Vermögensansicht (UI-Aufbau)

Diese Seite beschreibt, wie die Ansichten für Wertpapierdepots, Sachwerte-Konten und die Vermögensübersicht
(`Vermögen › Wertpapiere` / `Sachwerte`) aufgebaut sind, welche Bausteine sie teilen und welche Regeln für
Änderungen gelten. Sie gilt für macOS und iPhone/iPad; Abschnitt „Mobile Ansicht“ beschreibt die Unterschiede.

## Grundprinzip

Alle drei Ansichten zeigen *Bestände* (Positionen mit Menge, Kurs, Marktwert), keine Buchungsliste.
Sie bestehen aus denselben Bausteinen in derselben Reihenfolge, damit sich Depot, Sachwerte-Konto und Vermögen
gleich anfühlen:

1. **Kopf** (`AssetHeaderCard` in `AssetAccountFrame.swift`; in `Vermögen` die Summenkarte, ebenfalls vollbreit mit dem Gesamtwert rechts, auf dem iPhone untereinander): Name, Bank/Status, Wert (groß) und – rechts unter dem
   Gesamtwert – der Wertverlauf (`DepotValueChart`, #578/#761): die Depotwerte, die die Bank bei jedem Abruf gemeldet
   hat, und die Historie eines Datenbank-Imports (`depot_values`, siehe `docs/DEPOT_DATENMODELL.md`). Vor dem ersten
   Wert ist nichts gezeichnet, bekannte Werte gelten bis zum nächsten weiter; es wird nichts aus Buchungen geschätzt.
   Über dem Verlauf (`AssetValueChart`): links die Veränderung seit Beginn des Zeitraums (€ und %, beim Überfahren
   Tag, Wert und Veränderung bis dahin; das i-Symbol erklärt, dass das keine Rendite ist), rechts der Umschalter € / %
   und die Zeitraum-Chips 1M · 3M · YTD · 1J · 3J · Max mit Kalender für Monat, Quartal, Jahr und eigenen Zeitraum
   (`ChartPeriodChips`; sie setzen den App-Zeitraum, das Menü im Fuß erscheint nur bei minimiertem Kopf). Der
   %-Verlauf läuft über einen hinzukommenden Depot weiter, ohne Sprung (`DepotValueHistory.percentChange`); der
   €-Betrag der Veränderung steht nur, solange die Abdeckung seit dem Start gleich bleibt. Ohne positiven Startwert
   (eines Abschnitts) gibt es keinen %-Verlauf: Der Umschalter fehlt dann, das Diagramm zeigt Beträge. Achse ohne Cent, Endwert als Kapsel an der Achse,
   gepunktete Linie auf Höhe des Startwerts, „ab hier n von m“ markiert, wo ein Depot hinzukommt.
2. **Vier Kennzahlen** (`DepotKPITiles.swift`, `DepotKPIs.securities` / `.tangibles`):
   - Wertpapiere: Unrealisierte GuV · Tagesveränderung · Ausschüttungen · Gebühren & Steuern
   - Sachwerte: Einstandswert · Unrealisierte GuV · Tagesveränderung · Größte Position (der Gesamtwert steht schon im Kopf)
3. **Zusammensetzung** (`AssetCompositionCard`): Gruppierung (Nach Position / Anlageklasse / Instrument) ×
   Darstellung (Kreis | Balken | Kacheln). Alle Darstellungen verwenden dieselben Farben (`DepotColors`) und
   dieselbe Datenbasis (`DepotComposition`).
4. **Positionen | Aktivitäten | Sparpläne** (nur Wertpapierdepots; ⌘1, ⌘2, ⌘3): eine sortierbare Positionstabelle
   (`DepotPositionsTable`), die Aktivitätenliste (`DepotActivitiesView`) bzw. die Sparpläne (`plansTab`: aus den
   Sparplan-Käufen der Aktivitäten erkannt (Text „Sparplan“ oder der englische Ereigniscode `savings_plan`), im Raster
   von „Sparpläne & Investitionen“; `Vault.depot_savings_plans`). Es zählen nur Ausführungen in der Währung des Depots, es wird
   nichts umgerechnet; das Raster zeigt die Beträge in dieser Währung.
   Der Reiter hat einen eigenen Kopf (`DepotPlansChart` in `DepotPlansHeader.swift`) statt Wertverlauf und Kennzahlen:
   Name, Bank/Status und Depotwert wie sonst, darunter „… eingezahlt“ im Zeitraum, eine gedämpfte Zeile mit monatlicher
   Sparrate · Ø je Monat im Zeitraum (eingezahlt ÷ Monate des Zeitraums) · Kalendermonaten mit mindestens einer
   Ausführung („12 von 12 Monaten“) · ausgesetzten Ausführungen (Monate zwischen zwei Ausführungen eines Plans, je
   Plan gezählt) · aktiven Plänen (`DepotPlanFigures`), die Zeitraum-Chips und die eingezahlten Beträge je Monat,
   gestapelt je Plan (`PeriodColumns`); die Karte am Zeiger, auf iPhone und iPad nach einem Tipp, nennt, was jeder Plan in dem
   Monat eingezahlt hat. Die Monate folgen dem App-Zeitraum (`DepotPlans.window`: offener Beginn = erste Aktivität,
   höchstens 120 Monate). Ein vergangener Zeitraum wird zu seinem letzten Monat gerechnet: nur was bis dahin lief, zählt
   für Rate und „aktiv“. Die monatliche Sparrate ist die Summe der Ausführungen des letzten Monats (zwei Ausführungen zu
   50 € sind 100 €); ein laufender Monat mit weniger Ausführungen als der Monat davor zählt noch nicht. Läuft ein
   Plan mehrmals im Monat, nennt die Zeile die Tage („am 16., 26.“, ab vier Ausführungen „4× im Monat“). Das Raster
   zeigt so viele Monate des Zeitraums, wie neben der Karte „Anteil an der Sparrate“ (`DepotPlanShareCard`: Balken und
   Liste mit Rate und Anteil je aktivem Plan, gleiche Farben wie im Kopf) passen (12, 9 oder 6; schmal steht die Karte
   darunter, auf dem iPhone 4 Monate), zuerst die neuesten. Hat der Zeitraum mehr Monate, blättern Pfeile darin
   (`DepotPlans.page`), und die Zeile darüber nennt die gezeigten Monate und den Zeitraum („Juli 26 – Dez. 26 von
   Jan. 25 – Dez. 26“); ein neuer Zeitraum beginnt wieder bei den neuesten. Anders als „Sparpläne & Investitionen“
   (kontoübergreifend aus den Buchungen der Geldkonten) zeigt der Reiter nur dieses Depot, aus seinen
   Wertpapier-Aktivitäten. Jedes Wertpapier (nicht Guthaben und selbst benannte Sachwerte) hat einen
   Diagramm-Knopf, auch ohne bekannten Wert oder Kurs („Kursverlauf anzeigen“, `PriceHistorySheet`): die bekannten Kurse des Wertpapiers im
   Zeitraum der Chips als Linie in der Akzentfarbe, Käufe und Verkäufe als Marken (`PriceSeriesChart`). Über dem Diagramm
   steht der letzte Kurs, unter dem Zeiger der Kurs und der Handel dieses Tages. Nach mehr als sieben Tagen ohne Kurs bricht
   die Linie ab, ein einzelner Kurs ist ein Punkt. Währungen teilen sich keine Achse: Gibt es Kurse in mehreren, wählt der
   Nutzer eine (vorausgewählt: die häufigste im Zeitraum); ein Handel in anderer Währung steht ohne Kurs am unteren Rand.
   Ist nur ein Name bekannt (weder ISIN noch Kryptowährung), gibt es weder Marken noch Import, ein Hinweis sagt das. „Max“ beginnt beim ersten Kurs der gezeigten Währung, eine Zeile
   nennt ältere Käufe und Verkäufe. Ein Klick auf „Kauf“ oder „Verkauf“ in der Legende blendet die Marken aus und ein, solange
   das Fenster offen ist; die Achsen bleiben dabei gleich. Einen Wertverlauf je Position gibt es nicht
   (ADR 0015). Darunter stehen für Positionen mit ISIN und Kryptowährungen eine Zeile zu den importierten Kursen (Tage, Zeitraum, Währung; auch Tage, an denen ein Kurs von Hand gilt)
   und die Knöpfe „Kurse importieren …“ und, sobald Kurse gespeichert sind, „Gespeicherte Kurse (n) …“ (`StoredPricesSheet`: einen
   Kurs von Hand überschreiben oder löschen, oder nach einer Rückfrage mit der Anzahl der Tage alle importierten oder, bei Kryptowährungen, alle nachgeladenen löschen, die für alle Depots mit dem Wertpapier gilt). Der Import (`PriceImportSheet`) führt durch drei Schritte: (1) das gespeicherte
   Tickersymbol, (2) „Kursseite bei Yahoo öffnen“ (nur mit Symbol; öffnet nur den Browser, mit dem kürzesten Zeitraum aus 1, 2,
   5, 10 und 30 Jahren, der die Position seit dem ersten Kauf oder Depotstand abdeckt, ohne bekannten Beginn 1 Jahr
   (`PricePageRange`). Eine kleine Auswahl bietet stattdessen „Maximal (30 Jahre)“ an; sie wird nicht gespeichert. `max` nie:
   Dafür liefert die Seite Monatskurse, die der Import ablehnt), (3) „Aus Zwischenablage einfügen“ (⌘V; gelesen wird sie nur auf diesen Klick oder ⌘V) oder
   „Datei wählen …“, auch ohne Symbol. Bei bekannten Kryptowährungen steht das Symbol fest (`BTC-EUR`), bei anderen bleibt nur Schritt 3. Kryptowährungen
   haben zusätzlich „Fehlende Kurse nachladen“; ein Satz darunter sagt, was gesendet wird, danach nennt eine Zeile das Ergebnis; bleiben Tage offen, macht der nächste Klick dort weiter. Das Schließen des Fensters beendet das Nachladen, bis dahin geladene Tage bleiben. Sind Daten eingelesen, weichen die Schritte der Vorschau, „Andere Daten …“ holt sie zurück.
   Ein Import ergänzt die importierten Kurse oder ersetzt sie; fallen dabei Tage weg, nennt eine Rückfrage deren Anzahl. Übernommen werden die Daten und die Währung der gezeigten Vorschau (`PriceImportDraft`); sind die wegfallenden Tage inzwischen andere, zeigt sie den neuen Stand, statt zu löschen. Im Privatmodus sind Übernehmen, Speichern und Löschen gesperrt. Beide
   Fenster sind so hoch wie ihr Inhalt und scrollen erst, wenn der Bildschirm nicht reicht (`FittingScrollView`). Positionen, die nicht mehr im
   Bestand sind, aber einen Verlauf haben, stehen eingeklappt unter „Verkaufte Positionen“.
   Im Einzeldepot ist der Stift einer Wertpapierzeile ein Menü: „Stammdaten bearbeiten“ und „Einstandskurs
   bearbeiten …“ (auch im Kontextmenü, #1987). Der Dialog (`PurchasePriceSheet`) setzt den Einstandskurs pro Stück in
   Kontowährung, bei Anleihen in Prozent des Nennwerts; ein leeres Feld entfernt ihn. Ein Abruf ohne Einstandskurs (FinTS) behält ihn (#1812), ein Kurs der Bank hat Vorrang.
   „Stammdaten bearbeiten“ (`AssetClassificationSheet`) hat für Wertpapiere mit ISIN das Feld „Tickersymbol“; das
   Symbol steht in der Positionsliste hinter der ISIN, „Tickersymbol kopieren“ und „Bei Yahoo Finance öffnen“ (`SecurityPageMenuItem`, öffnet nur den Browser)
   im Kontextmenü.
   Ein Crypto-Bestand (#1836, `CryptoHoldingsUI.swift`, angelegt über Ablage › „Neuer Crypto-Bestand …“) ist ein Depot
   ohne Bank: über der Tabelle stehen „Position hinzufügen …“ und „Kurse aktualisieren“, der Stift und das Kontextmenü
   jeder Zeile bieten „Position bearbeiten …“ und „Position löschen …“ (statt „Einstandskurs bearbeiten …“: der
   Einstandskurs gehört zur Position). Vor dem Speichern wird der Euro-Kurs des Kürzels abgerufen
   (ein öffentlicher Kursdienst, Adresse in `crypto/prices.rs`; nur das Kürzel wird gesendet): ein unbekanntes Kürzel wird abgelehnt, ohne Netz wird die
   Position ohne neuen Kurs gespeichert (ein schon gespeicherter Kurs des Kürzels bleibt in Gebrauch) und ein
   Hinweis erscheint. Kurse werden nie automatisch abgerufen; jeder Abruf steht
   im Abruf-Protokoll (nur Anzahlen, keine Kürzel).
   Der Einstandskurs eines Crypto-Bestands nimmt beliebig viele Nachkommastellen an und wird ungerundet
   gespeichert; der Core rechnet Gewinn und Verlust mit diesem Wert.

**Reihenfolge:** Kopf → Kennzahlen → Zusammensetzung → Tabelle gilt für Einzeldepot und Sachwerte-Konto. Auf allen vier Seiten von `Vermögen` (Alles, Cash, Wertpapiere, Sachwerte) gilt: Kopf → Zusammensetzung → Inhaber- und Schalterleiste → Verlauf → Kennzahlen (wo es welche gibt) → Liste (#3728; der Verlauf steht unter der Zusammensetzung, wie der bisherige Cash-Verlauf); bei Wertpapieren kommt vor der Tabelle die Depotübersicht (Karte „Wertpapiere“, jede Zeile öffnet das Depot, Chevron `›`). Im Kopf von `Wertpapiere` wählt ein Zeitraum-Picker den Zeitraum von Ausschüttungen sowie Gebühren & Steuern.

**Gesamtverlauf (`Vermögen › Alles`, `WealthHistoryChart.swift`):** gestapelte Flächen Cash, Wertpapiere, Sachwerte und (wo vorhanden) Kartenguthaben, Verbindlichkeiten als Fläche unter der Nulllinie, darüber die Linie Nettovermögen. Alle Beträge kommen fertig aus `Vault.wealthHistory`. Ohne „Kredite und Karten abziehen“ entfällt die Schuldenfläche und die Linie zeigt die Vermögenswerte (`grossCents`); „Immobilien ausblenden“ lässt die Gegenstände der direkt gehaltenen Immobilien weg. Ein Klick auf eine Reihe in der Legende zeigt nur diese Reihe und filtert die Liste wie ein Klick in die Zusammensetzung; ein erneuter Klick oder Esc hebt das auf. Ein Klick auf einen Tag wählt den Stichtag. Der Umschalter im Fuß der Karte wählt „Nur Summe“ (Standard: nur die Linie mit Fläche, ohne Reihenauswahl) oder „Aufgeteilt“ (die gestapelten Klassen), gemerkt unter `wealth.historyStyle`. Unter dem Diagramm steht „Zusätzlich: …“ mit dem Wert je anderer Währung am Stichtag oder am letzten Tag (`Vault.wealthHistoryOtherCurrencies`, #569). Die Sachwerte-Seite zeigt den Verlauf ihrer Gegenstände (`Vault.assetItemsHistory`) als Linie oder Balken, ohne Kreis: Die Anteile zeigt die Zusammensetzung. Ist das Diagramm ausgeblendet, steht ihre Gruppierung in der Filterzeile.

Der Seitenrahmen (`AssetAccountFrame`) gibt die Slots vor (Kopf, Kennzahlen, Analyse, Inhalt) und entscheidet
anhand der verfügbaren Breite zwischen breitem und kompaktem Layout – nicht anhand der Plattform.

**Kopf (macOS):** Name, Wert und eine Zusatzzeile stehen auf dem Kopfband (`docs/KOPFBAND_UI.md`). Untertitel, Hinweise, Wertverlauf,
Zeitraum, Kennzahlen und Zusammensetzung liegen darunter auf dem neutralen Seitengrund. Ohne Wertverlauf wandert die Zeitraumwahl in die Fußzeile des Kopfs. Der Farbstil (Schiefer oder Graphit, jeweils Akzent oder Dezent) unter Einstellungen › Darstellung färbt das Band. Darunter folgt der graue Fenstergrund (`Theme.systemBackground`) mit der Tabelle. Tabellenzeilen (Positionen, verkaufte Positionen, Aktivitäten, Depotliste in `Vermögen › Wertpapiere`)
wechseln zwischen `Theme.row` und `Theme.rowAlternate`, mit „Kontrast erhöhen“ trennt sie auch eine Linie (`TableRowGround`); Spaltenkopf und Summenzeile liegen im Tagesband
(`Theme.dayBand`). iPhone/iPad: kein Kopfband, die Zeilenfarben gelten.

## Rechenlogik (rein, getestet)

Alle Zahlen kommen aus `DepotMetrics.swift` und werden in `DepotMetricsTests` geprüft; Views rechnen nicht selbst.

| Baustein | Zweck |
|---|---|
| `HoldingFigures` | GuV, Tagesveränderung, Preisbasis (je Stück / % vom Nennwert / unbekannt), Zwischenablage-Zeile |
| `DepotPosition` | Eine Tabellenzeile; gleiche Wertpapiere in mehreren Depots werden zusammengeführt (`merged`) |
| `DepotComposition` | Gruppiert nach Position/Klasse/Instrument, faltet den Rest („Weitere (n)“), begrenzt Segmente |
| `DepotColors` | Kollisionsfreie Farben je Bestand (bis 16 Positionen unterscheidbar) |
| `Treemap` | Squarified-Layout der Kacheln; bei mehr als 4 Kacheln mehrzeilig statt Streifen |
| `TangiblePositions` | Sachwert-Objekte als Positionen (Kurs nur, wo es eine Kursquelle gibt) |

Regeln:

- Prozentwerte der GuV sind immer *Summe der GuV / Summe der Einstände*, nie ein Mittel von Prozenten.
- Positionen ohne Einstandsdaten zeigen keine GuV (kein „0 %“) und fließen nicht in Summen ein.
- Anteile beziehen sich immer auf den gesamten Bestand, auch wenn die Suche die Liste einschränkt.
- Wert und Währung gehören zusammen: Fremdwährungsbeträge werden nicht stillschweigend addiert, sondern im
  Kachel-Untertext als „nicht enthalten“ ausgewiesen.
- Keine Kursverlaufs- oder Wertverlaufsdaten erfinden. Fehlt die Quelle, sagt die Oberfläche das.

## Zusammensetzung: Darstellung und Filter

- **Kreis**: Ring mit Legende; bis zu 8 Positionen erscheinen einzeln; ab 9 bleiben die 7 größten stehen, der Rest wird zu „Weitere (n)“ gefaltet (ein einzelner Rest wäre keine Gruppe). Anlageklassen und Instrumente werden nie gefaltet.
- **Balken**: gerankte Balken mit Anteil in %; zeigt bis zu 11 Einträge einzeln; ab 12 stehen die 10 größten da, der Rest ist „Weitere (n)“. Kacheln: bis 13 einzeln, ab 14 die 12 größten plus Rest.
- **Kacheln**: Treemap, Fläche ∝ Marktwert, Farbe = Farbe der Position/Gruppe aus Kreis und Balken, Textfarbe
  nach Luminanz. Oben links Name (fett) und „Marktwert · Anteil“; bei kleinen Kacheln nur Name, dann nur Anteil,
  nie abgeschnittene Zahlen. Hover (macOS) bzw. Tippen (iOS) zeigt eine Detailkarte unten rechts
  (Name, Marktwert, Anteil, Anzahl der Positionen).
- **Filter**: Klick/Tipp auf ein Segment, einen Balken, eine Legendenzeile oder eine Kachel filtert die darunter
  stehende Positionstabelle auf die Positionen dieses Segments (`DepotSlice.memberKeys`). Nochmaliges Klicken
  oder „Filter aufheben“ in der Titelzeile (bei wenig Platz nur das Symbol) der Karte hebt den Filter auf; die Karte ändert dabei ihre Größe nicht. Wechsel von Gruppierung oder Darstellung setzt ihn zurück.
  Der Filter gilt nur, solange die Karte das gewählte Segment zeichnet: Ist die Position verkauft, ohne positiven Wert oder in keinem
  gezeigten Depot, sind Tabelle, „Verkaufte Positionen“ und CSV-Export ungefiltert, ebenso die Karten der Anlageklassen, wenn ihre Klasse
  keinen positiven Wert hat.
- Die Auswahl der Darstellung wird je Ansicht gemerkt (`@AppStorage`: `depotCompositionDisplay`,
  `tangibleCompositionDisplay`, `wealthSecuritiesCompositionDisplay`, `wealthTangiblesCompositionDisplay`).
- Dieselbe Karte (`SliceCompositionCard`) zeigen auch „Alles“ und „Cash“ in Vermögen, mit Kreis/Balken/Kacheln
  und Klickfilter (dort: ein Bereich bzw. ein Konto). Der Umschalter ist wie am Kontodiagramm (#634) ein kleines
  Icon-Segment. Der Cash-Verlauf nutzt ebenfalls das Diagramm des Konto-Headers (Ausblenden, Linie, Balken),
  ohne Kreis: Die Anteile der Konten zeigt schon die Zusammensetzung. Eine gespeicherte Einstellung „Kreis“
  zeigt hier die Linie und bleibt für die anderen Ansichten.

- **Weitere aufklappen**: Bei einer langen Legende faltet die Karte den Rest zu „Weitere (n)“; „Weitere aufklappen“ unter dem
  letzten Eintrag klappt ihn in seine Positionen auf, „Weitere zusammenfassen“ faltet wieder.
- **Legende des Kreises**: neben dem Kreis so breit wie ihre Einträge, damit die Beträge nahe bei den Namen stehen; unter dem
  Kreis (iPhone) füllt sie die Breite. Unter dem Mauszeiger treten die anderen Einträge zurück. Eine Auswahl zeigen nur die
  Punkte, der Kreis und die fettere Zeile: Alle Texte bleiben lesbar.
- **Teilen** (`CompositionShare.swift`): Ein Knopf neben dem Umschalter gibt die Darstellung als Bild an das
  System-Teilen (`ShareLink`, PNG). Das Bild wird erst gezeichnet, wenn jemand ein Ziel wählt, mit
  derselben Zeichnung (`CompositionDrawing`) wie die Karte, im aktuellen Erscheinungsbild und in der Textgröße der App.

## Export und Filter der Tabellen

- **Als CSV exportieren** (`DepotCSV`): Positionen und Aktivitäten, genau was die Tabelle zeigt (Suche, Zeitraum, Art
  und Klickfilter der Zusammensetzung). Bei Positionen stehen Mengen- und Kurseinheit mit in der Datei (Anleihen: Nominal und Kurs in %, Positionen in
  Fremdwährung: Kurs in deren Währung). Die Sparpläne haben keinen Export. Der Knopf der Positionen steht über der
  Tabelle, der der Aktivitäten in deren Filterzeile.
- **Vorschläge aus Belegen** (`DepotDraftsCard`, nur Aktivitäten): Karte über der Liste, solange gelesene Belege auf eine
  Entscheidung warten (bisher DKB). Je Zeile Beleg anzeigen, Verwerfen, Übernehmen; ab zwei Vorschlägen „Alle
  übernehmen …“ mit Rückfrage, ab sechs zeigt „Alle anzeigen“ den Rest. Suche, Zeitraum und Filter wirken nicht darauf.
  Darüber steht bei diesen Depots immer, auch ohne Vorschläge und Aktivitäten, „Belege importieren …“
  (`DepotStatementsBar`): der Dateidialog öffnet sofort, die PDFs werden beim Depot abgelegt und gleich gelesen. Nach
  einer Übernahme nennt dieselbe Zeile die Zahl und bietet „Rückgängig“ an, je Schritt als Ganzes, solange die
  Depotseite offen ist.
- **Beleg einer Aktivität**: Aus einem Beleg übernommene Aktivitäten tragen in ihrer Zeile das Belegsymbol des Vorschlags
  (iPhone und iPad: „Beleg anzeigen“ in den aufgeklappten Details), neben dem Sprung zur Kontobuchung. Es öffnet das PDF
  und fehlt, sobald der Beleg gelöscht ist. Depots ohne solche Aktivitäten haben die Spalte nicht.
- **Jahr** (nur Aktivitäten): Menü mit den Jahren, in denen es Aktivitäten im gewählten Zeitraum gibt, zusätzlich zu
  Art und Suche; es setzt sich beim Wechsel des Depots und des Zeitraums zurück. Die Zeile unter dem Filter nennt
  „Jahr: 2026“ neben dem Zeitraum.

- **Sortierung der Aktivitäten**: Spaltenköpfe (schmal: Menü „Sortierung“) für Datum, Wertpapier, Art, Bruttobetrag,
  Gebühren und Steuern; Standard Datum absteigend. Beträge verschiedener Währungen werden nie verglichen: die Währungen
  bleiben zusammen (Euro zuerst), Zeilen ohne Betrag stehen am Ende. Der CSV-Export folgt der Reihenfolge.

## Positionstabelle

Spalten (breit): Position | Menge / Einheit | Kurs | Marktwert ▾ | Anteil | GuV € / % und ✎ (Klassifizierung ändern),
darunter eine Summenzeile. Überschriften sortieren; die Sortierung gilt je Ansicht.
Vor dem Namen steht eine Kachel (`PositionLogoIcon`): das Logo des ETF-Emittenten oder Unternehmens, wenn unter Einstellungen › Darstellung › Logos ein Anbieter gewählt ist und das Verzeichnis die Position kennt, sonst das Symbol ihrer Klasse. Ohne Anbieter oder bei ausgeschaltetem „Logos in der Depotansicht“ gibt es keine Kachel (`LOGOS_UI.md`).
Die Tabelle ist in Depot, Sachwerte-Konto und `Vermögen` dieselbe Komponente. In `Vermögen › Wertpapiere` steht unter jeder Position, in welchem Depot sie liegt (`depotLabel`); die Depotliste darüber springt per Klick (Chevron) ins Depot.

Im **Sachwerte-Konto** auf dem Mac folgt die ausgewählte Zeile dem Kopfband wie in der Buchungsliste.
Der Streifen links bleibt auch in der schmalen Ansicht mit aufgeklappten Details sichtbar.
Gewinne und Verluste behalten ihr Vorzeichen. Ehemalige Positionen sind nur außerhalb der Auswahl abgedimmt.

**ISIN kopieren:** neben der Kennung jeder Zeile, im Kontextmenü (auch bei den Aktivitäten) und in der aufgeklappten
Zeile (`IsinCopy.swift`). Wie jedes Kopieren von Beständen gesperrt, solange der Privatmodus an ist.

**ISIN-Suche:** Positionen mit gültiger ISIN haben einen Lupen-Knopf (iPhone: in der aufgeklappten Zeile) und den
Kontextmenü-Eintrag „ISIN bei DuckDuckGo suchen“ (`IsinSearch.swift`). Erst der Klick öffnet den Browser; die
Suchmaschine erhält dabei die ISIN, sonst nichts aus dem Tresor. Die App selbst ruft nichts ab. Im Privatmodus
gesperrt.

**Je Position:** Unter dem Kurs steht der Einstandskurs („EK“), unter dem Marktwert die Veränderung zum Vortag in
Prozent (Betrag im Tooltip und in den Details); nach ihr lässt sich sortieren. Fehlt der Wert, steht nichts da. Über
Depots zusammengefasste Zeilen zeigen beides nur, wenn es für alle Teile vorliegt (Einstandskurs: überall gleich). Im
Depot führt „Aktivitäten anzeigen“ (Kontextmenü) zur Aktivitätenliste, gefiltert auf die ISIN.

**Vermögen › Wertpapiere** (`WealthSecuritiesTable.swift`): Die Tabelle aller Depots hat Suche, CSV-Export
(wie angezeigt; im Privatmodus gesperrt) und die verkauften Positionen mit Depotnamen. Den Wertverlauf gibt es, wo genau
ein Depot die Position hält; bei mehreren führt das Kontextmenü „Depot … öffnen“ dorthin. Bei gewähltem Stichtag entfällt die Liste der
verkauften Positionen (sie gilt für heute).

Die Positionstabelle braucht 860 pt (mal Schriftgröße); darunter, etwa auf dem iPad im Hochformat, zeigt sie
Listenzeilen.

Sortierbare Spaltenköpfe tragen ein blasses ⇅, die aktive Spalte den Pfeil ihrer Richtung.

## Mobile Ansicht (iPhone, kompakte Breite)

Die kompakte Variante ist eine **eigene Darstellung**, keine verkleinerte Desktop-Tabelle:

- **Kopf**: Name über die volle Zeile (bis zu zwei Zeilen), Wert darunter linksbündig, Statuszeilen umbrechen.
- **Kennzahlen**: zwei Spalten; bei sehr großer Schrift eine Spalte. Titel dürfen auf zwei Zeilen umbrechen.
- **Zusammensetzung**: Gruppierung als Menü („Nach Position ⌄“), Darstellung als Icon-Umschalter
  (Kreis/Balken/Kacheln); Legende unter dem Diagramm.
- **Positionen**: Listenzeilen mit Name + Unterzeile links, Marktwert + GuV/Anteil rechts; ein Tipp klappt die
  Details auf (Menge, Kurs, ISIN/WKN, Bankhinweis, ✎ und Sprung zur Buchung). Mindesthöhe 52 pt für Touch.
- **Aktivitäten**: gleiches Muster; der Filter ist ein Menü statt eines segmentierten Pickers.
- **Suche**: eigenes Feld der Ansicht; es darf Inhalte nicht transparent überlagern.
- **Dynamic Type**: geprüft in `large` und `accessibility-medium`; nichts darf mitten im Wort oder in Zahlen
  abgeschnitten werden.

Regel für plattformübergreifende Änderungen: iOS-Anpassungen dürfen auf macOS weder Spalten verdrängen noch
Funktionen verstecken noch Touch-Abstände einführen. Entscheidungen laufen über die **verfügbare Breite**
(`wide`-Schwellen mal `textScale`), nur Interaktionen (Hover vs. Tippen, Menü vs. Segment) über `#if os(...)`.

## Depot-Ordner: Diagramm im Kopfbereich (`DepotGroupChart`)

Enthält ein Ordner, eine Bank oder eine eigene Gruppe nur Wertpapierdepots, zeigt der Kopfbereich den
Wertverlauf der Depots (`Vault.depotValueHistory`), nicht den aus Buchungen zurückgerechneten Saldo (der ist
bei Depots ohne Buchungen flach: ein Balken, ein Punkt). Der Zeitraum des Menüs schneidet die Punkte zu wie in
der Depotansicht (`depotPeriodRange`).

- **Linie:** die Treppenlinie von `DepotValueChart` (Teilsummen gestrichelt).
- **Balken:** je Tag gilt der letzte bekannte Wert bis zur nächsten Bewertung (`DepotGroupChart.dailyValues`);
  ein Balken ist der Durchschnitt seiner Tage, die Balkenbreite wählt das Menü daneben.
- **Kein Kreis:** Depots haben keine Ausgaben zum Aufteilen; Knopfleiste und Rechtsklick-Menü bieten nur Linie
  und Balken. Eine gespeicherte Einstellung „Kreis“ zeigt hier die Linie und bleibt für die anderen Ansichten.

## Datenlage (`DepotHistoryCoverageSheet`)

Sheet „Datenlage …“ (nur macOS, ein Diagnosewerkzeug für den Desktop; `.capturableSheet`), erreichbar über die Aktionszeile des Depotkopfs (`DepotDetailView`) und über den
Titelbereich von Vermögen › Wertpapiere (`WealthView`, alle Depots). Es zeigt je Depot (aufklappbar, bei einem Depot
offen): den Depotwert je Quelle (Abruf, Import, zusammen) als Mini-Zeitstrahl, Lücken als Liste, die Positionen im
Bestand, „Im Bestand ohne Wertverlauf“ und „Wertverlauf ohne Bestand“ (verkauft oder nicht mehr gemeldet). Alle Zeitstrahlen
teilen eine Achse (frühester erster Tag bis heute, `CoverageAxis`), Segmente sind die Abschnitte, Marken die Lücken;
Positionen in anderer Währung haben eine eigene Farbe. Die Lückenregel steht nur im Kern (`docs/DEPOT_DATENMODELL.md`),
die Ansicht rechnet nichts nach. Depot- und Positionsnamen sind `.sensitive()`. Der Core-Aufruf läuft über
`model.vaultOffMain` (`DepotHistoryCoverageModel`). Einen Knopf zum Nachladen gibt es hier nicht: Kurse gehören in den Kursverlauf der
Position (ADR 0015). Früher berechnete Depotwerte erscheinen weiter als eigene Zeile „Berechnet“. Prüfen: `--demo-seed --select "Krypto-Depot" --demo-sheet datenlage` bzw.
`--view vermoegen-wertpapiere --demo-sheet datenlage-vermoegen`.

## Depot-Ordner (`DepotFolderOverview`)

Ein Ordner, eine Bank oder eine eigene Gruppe, die nur Wertpapierdepots enthält, hat kaum Buchungen.
Statt der leeren Buchungsliste zeigt die Ansicht dort:

- **Eine Karte je Depot:** Name, Bank, aktueller Wert mit Stand-Datum und die Wertänderung im
  gewählten Zeitraum (erste bis letzte Bewertung darin, `DepotValueHistory.change`). Ein Klick öffnet das Depot.
- **Die Positionen aller Depots** in einer Tabelle (`WealthSecuritiesTable`, dieselbe wie unter Vermögen):
  ein Wertpapier in mehreren Depots ist eine Zeile.

Vorhandene Buchungen stehen weiter darunter; „Keine Buchungen“ erscheint dort nicht. Gemischte Ordner
(Giro- und Depotkonten) bleiben unverändert.

## Regeln für Änderungen

- **Schrift**: `.appFont(...)` statt `.font(...)` (`scripts/lint-fonts.sh`). Feste Breiten/Höhen mit Text mit
  `@Environment(\.textScale)` multiplizieren; kein `minimumScaleFactor` als Notlösung.
- **Datenschutz** (Problem-melden-Screenshot, Datenschutzmodus): Beträge, Salden, Anteile und Diagramme mit
  `.sensitive(.amounts)`; IBANs, Namen, Gegenparteien und Notizen mit `.sensitive()`; Kategorie-, Wertpapier- und Klassennamen mit `.sensitive(.labels)`; eigene
  Sachwert-Namen als `.personal`. Das gilt auch für Treemap und Detailkarte. Datumsangaben, Banknamen und
  Fehlertexte bleiben sichtbar.
- **Performance**: Kernaufrufe über 16 ms laufen über `model.vaultOffMain`; kein `list_transactions` für Zählungen
  oder Summen.
- **Texte**: keine Marken fremder Banking-/Finanzsoftware, keine Produktvergleiche; alle Strings in
  `Localizable.xcstrings` (DE + EN), danach `scripts/xcstrings.py format`.
- **Tests**: neue Rechenlogik in `DepotMetricsTests` (Reine Funktionen vor Views). Layout wird mit
  `--screenshot` geprüft, schmale Fenster mit `--window-width`, große Schrift mit `--text-size larger`,
  Datenschutz mit `--redact`.
- **Verlauf**: Werte kommen nur aus gemeldeten Depotwerten und einem Import (`depot_values`), nie aus Kursen oder
  Buchungen geschätzt. Der Wert einer Position ist Menge × Kurs, also kein Kursverlauf; das Blatt sagt das.

## Prüfen

```bash
cd GiroCrabApp
swift build -q && swift test -q
.build/debug/GiroCrabMac --demo-seed --select einzeltitel --screenshot /tmp/depot.png
.build/debug/GiroCrabMac --demo-seed --select einzeltitel --window-width 760 --text-size larger --screenshot /tmp/depot-schmal.png
```

iPhone: App mit `--demo-seed` im Simulator (iPhone Plus/Max) starten, Dynamic Type über
`xcrun simctl ui <udid> content_size accessibility-medium` umstellen.
