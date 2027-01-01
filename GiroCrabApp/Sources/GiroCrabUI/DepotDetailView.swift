import SwiftUI
import GiroCrabCore

/// Everything the depot view loads for one depot in one pass.
struct DepotData {
    let accountId: Int64
    /// Vault generation the data came from: data of another vault is never shown.
    let revision: Int
    let assets: [ClassifiedAsset]
    let transactions: [SecurityTransaction]
    /// Read from PDF statements, not approved yet.
    let drafts: [SecurityDraft]
    /// Activity id → stored PDF statement it was approved from.
    let documents: [Int64: Int64]
    /// The depot's value history (all of it; the period cuts it for the chart).
    let valuePoints: [DepotValuePoint]
    /// Positions no longer held that have a history, the latest sale first.
    let soldPositions: [ValuePosition]
    /// Savings plans recognised in the activities (nil: not loaded).
    var plans: InvestmentDashboard?
    /// The period `plans` were worked out for (`DepotPlans.key`): plans of another period are never shown.
    var plansKey = ""
    var holdings: [Holding] { assets.map(\.holding) }

    init(accountId: Int64, revision: Int, assets: [ClassifiedAsset], transactions: [SecurityTransaction], drafts: [SecurityDraft] = [],
         documents: [Int64: Int64] = [:],
         valuePoints: [DepotValuePoint], valuePositions: [ValuePosition], plans: InvestmentDashboard? = nil,
         plansKey: String = "") {
        self.plans = plans
        self.plansKey = plansKey
        self.accountId = accountId
        self.revision = revision
        self.assets = assets
        self.transactions = transactions
        self.drafts = drafts
        self.documents = documents
        self.valuePoints = valuePoints
        soldPositions = valuePositions.filter(\.isSoldSecurity).sorted { $0.lastDate > $1.lastDate }
    }
}

enum DepotLoadState {
    case loading
    case failed(String)
    case loaded(DepotData)
}

enum DepotFormat {
    static func percent(_ value: Double, signed: Bool = false, digits: Int = 2) -> String {
        let f = value.formatted(.number.precision(.fractionLength(digits)))
        return (signed && value > 0 ? "+" : "") + f.replacingOccurrences(of: "-", with: "−") + " %"
    }

    static func tint(_ cents: Int64) -> Color { cents > 0 ? Theme.inflow : (cents < 0 ? Theme.negative : Theme.text) }

    static func coverage(_ f: DepotFigure) -> String? {
        f.isPartial ? String(localized: "für \(f.covered) von \(f.total) Positionen") : nil
    }

    static func relative(_ unix: Int64) -> String {
        let f = RelativeDateTimeFormatter()
        f.locale = .autoupdatingCurrent
        f.unitsStyle = .full
        return f.localizedString(for: Date(timeIntervalSince1970: TimeInterval(unix)), relativeTo: Date())
    }
}

/// Toolbar switch (macOS) / header switch (iOS) of the depot view.
struct DepotTabPicker: View {
    @Environment(AppModel.self) private var model
    var body: some View {
        #if os(iOS)
        @Bindable var model = model
        MobileScopePicker(title: "Ansicht", values: DepotTab.allCases, selection: $model.depotTab) {
            Text($0.title)
        }
        #else
        picker.fixedSize()
        #endif
    }

    private var picker: some View {
        @Bindable var model = model
        return Picker("Ansicht", selection: $model.depotTab) {
            ForEach(DepotTab.allCases) { Text($0.title).tag($0) }
        }
        .modifier(ToolbarPickerStyle())
        .labelsHidden()
        .help("Positionen, Wertpapieraktivitäten, Ausschüttungen oder Sparpläne (⌘1, ⌘2, ⌘3, ⌘4)")
    }
}

/// A securities depot as a view of its own: value, four depot figures, positions or activities.
/// No cash flow, budgets, booking scopes or booking filters; the search and the sort are the view's own.
/// Layout, building blocks and the rules for changing it: `docs/DEPOT_UND_VERMOEGEN_UI.md`.
struct DepotDetailView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.reportRedaction) private var redaction
    let account: Account

    @State private var load: DepotLoadState = .loading
    /// Year of the distributions tab (nil: every year), at first the running one; its own, not the depot period.
    @State private var distributionYear: Int? = DistributionData.year(of: Date())
    @State private var distributionState = DistributionsState()
    @State private var reloadToken = 0
    @State private var decidingDrafts = false
    /// Newest last; other depots and vaults keep theirs.
    @State private var approvals: [DraftApproval] = []
    @State private var draftDocument: DocumentInfo?
    @State private var query = ""
    @State private var sort = DepotSort()
    @State private var activityFilter = DepotActivityFilter.all
    @State private var activitySort = ActivitySort()
    @State private var activityYear: Int?
    /// The activity a jump led to: scrolled to and tinted for a moment.
    @State private var revealedActivity: RowReveal?
    /// The plans grid page: how many months before the period's last month it ends (0: the newest).
    @State private var planGridBack = 0
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var sizeClass
    private var planGridSizes: [Int] { sizeClass == .compact ? [4] : [12, 9, 6] }
    #else
    private var planGridSizes: [Int] { [12, 9, 6] }
    #endif
    @State private var compositionMode = DepotCompositionMode.position
    /// Positions behind the slice clicked in the composition card (nil: all).
    @State private var compositionFilter: Set<String>?
    @State private var editingClassification: ClassificationEditRequest?
    @State private var historyRequest: PriceHistoryRequest?
    @State private var purchaseRequest: PurchasePriceRequest?
    @State private var demoSheetShown = false
    @State private var coverageShown = false
    @State private var csvDocument = CSVFileDocument(data: Data())
    @State private var csvFilename = "GiroCrab-Depot"
    @State private var showCSVExporter = false

    private var currency: String { account.currency.isEmpty ? "EUR" : account.currency }

    /// Data of this depot only: while another depot's data is still on its way, nothing is shown.
    private var data: DepotData? {
        if case .loaded(let d) = load, d.accountId == account.id { return d }
        return nil
    }

    private var syncStamp: Int64 {
        model.connections.first { $0.id == account.connectionId }?.lastSyncUnix ?? 0
    }

    /// Anything that can change what the depot shows reloads it: the account's value, a sync, a
    /// classification, the vault itself.
    private var loadKey: String {
        "\(account.id)-\(account.balanceCents)-\(account.balanceDate)-\(account.archivedUnix ?? 0)-\(model.assetClassificationVersion)-\(syncStamp)-\(model.documentsVersion)-\(model.vaultRevision)-\(reloadToken)-\(model.cryptoStore.revision)"
    }

    var body: some View {
        // The depot has its own search: it never reads or changes the booking list's search or filters.
        AssetAccountFrame(
            searchText: $query,
            searchPrompt: "Wertpapier, ISIN oder WKN",
            reveal: revealedActivity,
            top: { tabPicker },
            header: { header },
            metrics: { wide in
                // the plans tab has its figures in the header line
                if let data, model.depotTab != .plans, !showsDistributions { metrics(data, wide: wide) }
                // the distributions chart sits on the header band like the other tabs' figures; the rest below it
                if let data, showsDistributions { distributions(data, wide: wide, part: .chart) }
            },
            analysis: {
                if let data, model.depotTab == .positions, !data.assets.isEmpty { analysisSection(data) }
            },
            content: { wide in content(wide: wide) }
        )
        .capturableSheet(item: $editingClassification) { AssetClassificationSheet(request: $0).environment(model) }
        #if os(macOS)
        .capturableSheet(isPresented: $coverageShown) { DepotHistoryCoverageSheet(accountIds: [account.id]).environment(model) }
        #endif
        .capturableSheet(item: $draftDocument) { DocumentPreviewSheet(doc: $0).environment(model) }
        .capturableSheet(item: $historyRequest) { PriceHistorySheet(request: $0).environment(model) }
        .capturableSheet(item: $purchaseRequest) { PurchasePriceSheet(request: $0) { reloadToken += 1 }.environment(model) }
        // the request names a position of this vault: another vault (demo / own) closes the sheet
        .onChange(of: model.vaultRevision) { purchaseRequest = nil }
        .task(id: loadKey) { await reload() }
        .onChange(of: account.id) { activityYear = nil; planGridBack = 0; distributionState.pickedMonth = nil }
        // the year menu offers only the years of the period: a new period drops a year it no longer holds
        .onChange(of: model.depotPeriodTitle) { activityYear = nil }
        // the plans follow the period (the chart chips)
        .onChange(of: model.depotPeriodTitle) { _, _ in
            planGridBack = 0
            Task { await reloadPlans() }
        }
        .onChange(of: data == nil ? nil : arrivingActivity, initial: true) { _, reveal in
            if let reveal { showRevealed(reveal) }
        }
        .task(id: revealedActivity) {
            guard revealedActivity != nil else { return }
            try? await Task.sleep(for: .seconds(2.5))
            if !Task.isCancelled { withAnimation(Motion.animation(.easeOut(duration: 0.6))) { revealedActivity = nil } }
        }
        // privacy mode turned on while the save panel is open: close it, nothing gets written
        .onChange(of: model.exportAllowed) { if !model.exportAllowed { showCSVExporter = false; csvDocument = CSVFileDocument(data: Data()) } }
        .fileExporter(isPresented: $showCSVExporter, document: csvDocument, contentType: .commaSeparatedText,
                      defaultFilename: csvFilename) { result in
            if case .failure(let e) = result { model.showError(String(localized: "Export fehlgeschlagen"), e.localizedDescription) }
        }
    }

    private var arrivingActivity: RowReveal? {
        model.arrival?.view.item == .account(account.id) ? model.arrival?.activity : nil
    }

    /// Lifts only what hides the activity (kind, year, search, period), then scrolls to it.
    private func showRevealed(_ reveal: RowReveal) {
        model.arrival = nil
        // gone since the distributions were loaded (a sync): the activities as they are
        guard let t = data?.transactions.first(where: { $0.id == reveal.id }) else { return }
        let shown = DepotActivities.revealing(t, .init(filter: activityFilter, year: activityYear, query: query))
        (activityFilter, activityYear, query) = (shown.filter, shown.year, shown.query)
        let (from, to) = model.depotPeriodRange
        if !DepotActivities.inPeriod(t.bookingDate, from: from, to: to) { model.interactivePeriod = .all }
        revealedActivity = reveal
    }

    // MARK: CSV export (what the table shows: search, period and filter applied)

    private func shownPositions(_ data: DepotData) -> [DepotPosition] {
        let positions = DepotPosition.make(data.assets)
        return DepotPosition.sorted(DepotPosition.filtered(DepotPosition.filtered(positions, query: query), keys: DepotComposition.effective(compositionFilter, in: data.assets), inventory: positions), by: sort)
    }

    private func shownActivities(_ data: DepotData) -> [SecurityTransaction] {
        let (from, to) = model.depotPeriodRange
        let items = DepotActivities.filtered(data.transactions, accountId: account.id, filter: activityFilter,
                                             query: query, from: from, to: to)
        return DepotActivities.sorted(DepotActivities.inYear(items, activityYear), by: activitySort)
    }

    private func exportCSV(_ data: DepotData) {
        guard model.exportAllowed else { return }
        switch model.depotTab {
        case .positions:
            csvDocument = CSVFileDocument(data: Data(DepotCSV.positions(shownPositions(data), currency: currency).utf8))
            csvFilename = DepotCSV.filename(account: account.name, kind: "Positionen")
        case .activities:
            csvDocument = CSVFileDocument(data: Data(DepotCSV.activities(shownActivities(data), currency: currency).utf8))
            csvFilename = DepotCSV.filename(account: account.name, kind: "Aktivitaeten", year: activityYear)
        case .distributions, .plans:
            return   // no export of their own (the activities export the distributions)
        }
        showCSVExporter = true
    }

    private func exportButton(_ data: DepotData) -> some View {
        HStack {
            Spacer()
            Button { exportCSV(data) } label: { Label("Als CSV exportieren …", systemImage: "square.and.arrow.up") }
                .buttonStyle(.borderless)
                .disabled(!model.exportAllowed)
                .help("Exportiert, was die Tabelle gerade zeigt (Suche, Zeitraum und Filter)")
        }
    }

    /// iPhone: the tab switch sits in the page (macOS: in the toolbar).
    @ViewBuilder
    private var tabPicker: some View {
        #if os(iOS)
        DepotTabPicker().frame(maxWidth: .infinity)
        #endif
    }
}

/// Loading spinner of the asset account pages that appears only when loading takes longer than `delay`: a quick
/// account switch shows no spinner where the chart is about to appear (#1537).
struct DelayedLoadingIndicator: View {
    nonisolated static let delay: Duration = .milliseconds(300)
    @State private var visible = false

    var body: some View {
        ProgressView().controlSize(.small).frame(maxWidth: .infinity).padding(.top, 30)
            .opacity(visible ? 1 : 0)
            .task {
                try? await Task.sleep(for: Self.delay)
                if !Task.isCancelled { visible = true }
            }
    }
}

extension DepotDetailView {

    @ViewBuilder
    private func content(wide: Bool) -> some View {
        if case .failed(let message) = load {
            failure(message)
        } else if let data {
            VStack(alignment: .leading, spacing: 8) {
                historyBanner
                // activities: the button sits in their filter row; positions have none
                if model.depotTab == .positions, !data.assets.isEmpty { exportButton(data) }
                switch model.depotTab {
                case .positions: positionsTab(data, wide: wide)
                case .activities: activitiesTab(data, wide: wide)
                case .distributions: distributions(data, wide: wide, part: .details)
                case .plans: plansTab(data)
                }
            }
        } else {
            DelayedLoadingIndicator()
        }
    }

    private func distributions(_ data: DepotData, wide: Bool, part: DistributionsView.Part) -> some View {
        DistributionsView(page: .account(account.id), depots: [account], stamp: DistributionData.revision(of: data.transactions), assets: data.assets,
                          state: distributionState, part: part, wide: wide, query: query, yearPick: $distributionYear)
    }

    private func reload() async {
        let id = account.id, revision = model.vaultRevision, period = model.depotPeriodRange
        if case .loaded(let d) = load, d.accountId == id, d.revision == revision {} else { load = .loading }
        do {
            let result = try await model.vaultOffMain { vault in
                let transactions = try vault.listSecurityTransactions(accountId: id)
                return (try vault.classifiedAssets(accountId: id), transactions,
                        try vault.depotValueHistory(accountIds: [id], days: DepotValueHistory.lookbackDays),
                        try vault.depotValuePositions(accountId: id),
                        try Self.plans(vault, accountId: id, period: period, transactions: transactions),
                        try vault.listSecurityDrafts(accountId: id),
                        try vault.securityActivityDocuments(accountId: id))
            }
            // nil: locked or swapped meanwhile; a cancelled load never replaces newer data
            guard !Task.isCancelled, let result else { return }
            let data = DepotData(accountId: id, revision: revision, assets: result.0, transactions: result.1, drafts: result.5,
                                 documents: result.6,
                                 valuePoints: result.2, valuePositions: result.3, plans: result.4,
                                 plansKey: DepotPlans.key(period))
            load = .loaded(data)
            // the period changed while this load ran: its plans are of the period it started with
            if period != model.depotPeriodRange { Task { await reloadPlans() } }
            // (developer) `--demo-sheet datenlage`: the coverage sheet of this depot, once
            if model.options.demoSheetName == "datenlage", !demoSheetShown {
                demoSheetShown = true
                coverageShown = true
            }
            // (developer) `--demo-sheet position-history` (and the sheets it opens): once, the first position
            if ["position-history", "price-import", "stored-prices", "loaded-prices"].contains(model.options.demoSheetName), !demoSheetShown,
               let request = DepotPosition.make(data.assets).lazy.compactMap({ PriceHistoryRequest(position: $0, accounts: [id]) }).first {
                demoSheetShown = true
                historyRequest = request
            }
        } catch {
            guard !Task.isCancelled else { return }
            load = .failed(describe(error))
        }
    }

    /// The plans of the period's months (`DepotPlans.window`).
    nonisolated private static func plans(_ vault: Vault, accountId: Int64, period: (String?, String?),
                                          transactions: [SecurityTransaction]) throws -> InvestmentDashboard {
        let earliest = transactions.map(\.bookingDate).filter { $0.count >= 7 }.min()
        let w = DepotPlans.window(from: period.0, to: period.1, earliest: earliest)
        return try vault.depotSavingsPlans(accountId: accountId, months: UInt32(w.months), endOffsetMonths: UInt32(w.endOffset))
    }

    /// The plans for the period shown now (nil while they are being worked out for it).
    private func currentPlans(_ data: DepotData?) -> InvestmentDashboard? {
        guard let data, data.plansKey == DepotPlans.key(model.depotPeriodRange) else { return nil }
        return data.plans
    }

    /// Only the savings plans again, after the period changed: the rest of the depot stays as loaded.
    private func reloadPlans() async {
        let id = account.id, revision = model.vaultRevision, period = model.depotPeriodRange
        guard case .loaded(let d) = load, d.accountId == id, d.revision == revision else { return }
        let transactions = d.transactions
        let plans: InvestmentDashboard?
        do {
            plans = try await model.vaultOffMain {
                try Self.plans($0, accountId: id, period: period, transactions: transactions)
            }
        } catch {
            guard !Task.isCancelled, period == model.depotPeriodRange else { return }
            load = .failed(describe(error))
            return
        }
        // nil: locked or swapped meanwhile; the depot, its activities or the period changed again: this answer is stale
        guard !Task.isCancelled, let plans, period == model.depotPeriodRange,
              case .loaded(var current) = load, current.accountId == id, current.revision == revision,
              current.transactions.count == transactions.count else { return }
        current.plans = plans
        current.plansKey = DepotPlans.key(period)
        load = .loaded(current)
    }

    /// The last sync read only part of the history: said in the depot itself, with the way on.
    @ViewBuilder
    private var historyBanner: some View {
        if let id = account.connectionId, let progress = model.historyIncomplete[id],
           let connection = model.connections.first(where: { $0.id == id }) {
            HStack(spacing: 10) {
                Image(systemName: "clock.arrow.circlepath").foregroundStyle(Theme.warning)
                VStack(alignment: .leading, spacing: 4) {
                    Text("Historie noch nicht vollständig. Der nächste Abruf setzt sie fort.")
                        .appFont(.callout)
                    if progress.total > 0 {
                        ProgressView(value: progress.fraction).tint(Theme.warning)
                        Text(progress.text).appFont(.caption, monospacedDigit: true).foregroundStyle(BandText.secondary)
                    }
                }
                Spacer(minLength: 8)
                Button("Weiter abrufen") { model.requestFullSync(connection) }
                    .disabled(model.syncingConnectionID != nil)
            }
            .padding(10)
            .background(RoundedRectangle(cornerRadius: 10, style: .continuous).fill(Theme.warning.opacity(0.12)))
        }
    }

    private func failure(_ message: String) -> some View {
        ContentUnavailableView {
            Label("Depot konnte nicht geladen werden", systemImage: "exclamationmark.triangle")
        } description: {
            Text(message)
        } actions: {
            Button("Erneut versuchen") { reloadToken += 1 }
        }
        .padding(.top, 30)
    }

    // MARK: header

    private var header: some View {
        let value = DepotValue.resolve(reportedCents: account.balanceCents, holdings: data?.holdings ?? [])
        return AssetHeaderCard(
            account: account,
            title: account.name,
            valueCents: value.cents,
            valueLabel: value.source == .positionSum ? String(localized: "Summe der Positionen") : String(localized: "Depotwert"),
            bandExtra: showsDistributions || model.depotTab == .plans
                ? data.flatMap { DepotKPIs.gainLine($0.assets, currency: currency) } : nil,
            periodForDepot: true,
            valueHelp: "Depotwert laut Bank. Das Guthaben des Verrechnungskontos ist nicht enthalten.",
            // the distributions tab has its own period and figures: name, bank and value only
            plain: showsDistributions,
            subtitle: {
                if !account.bankName.isEmpty {
                    Text(account.bankName).appFont(.caption).foregroundStyle(BandText.secondary).lineLimit(1)
                }
                if !showsDistributions { statusLine }
                if !showsDistributions, !positionCountText.isEmpty, model.depotTab != .plans {
                    Text(positionCountText).appFont(.caption).foregroundStyle(BandText.secondary).lineLimit(1)
                }
            },
            valueNote: {
                if let diff = value.differenceCents {
                    Text("Positionen: \(Money.format(value.positionSumCents, currency: currency)) (\(Money.signed(diff, currency: currency)) Differenz)")
                        .sensitive(.amounts)
                        .appFont(.caption2, monospacedDigit: true).foregroundStyle(Theme.warning)
                        .multilineTextAlignment(.trailing)
                        .help("Der gemeldete Depotwert und die Summe der Positionen weichen voneinander ab, z. B. durch unterschiedliche Bewertungszeitpunkte.")
                }
            },
            accessory: {
                if model.depotTab == .plans {
                    DepotPlansChart(dashboard: currentPlans(data), currency: currency)
                } else {
                    AssetValueChart(content: valuationHistory, currency: currency,
                                    footnote: DepotValueHistory.footnote, periodControl: .depot)
                }
            },
            actions: {
                #if os(macOS)
                // the coverage of the value history: only where the value history is shown
                if model.depotTab != .plans, !showsDistributions { coverageButton }
                #endif
            }
        )
    }

    #if os(macOS)
    private var coverageButton: some View {
        Button { coverageShown = true } label: {
            Label("Datenlage …", systemImage: "calendar.badge.checkmark").lineLimit(1).fixedSize(horizontal: true, vertical: false)
        }
        .buttonStyle(.borderless)
        .help("Zeigt, für welche Tage der Wertverlauf Werte hat und wo Lücken sind")
    }
    #endif

    private var showsDistributions: Bool { model.depotTab == .distributions }

    private var positionCountText: String {
        guard let data else { return "" }
        return String(localized: "\(data.assets.count) Positionen")
    }

    /// "Bewertung vom 14.11.2026 · Abruf vor 2 Stunden"; each part only when the data has it.
    @ViewBuilder
    private var statusLine: some View {
        let parts = [
            account.balanceDate.isEmpty ? nil : String(localized: "Bewertung vom \(DateText.medium(account.balanceDate))"),
            syncStamp > 0 ? String(localized: "Abruf \(DepotFormat.relative(syncStamp))") : nil,
        ].compactMap { $0 }
        Text(parts.isEmpty ? String(localized: "Noch kein Abruf") : parts.joined(separator: " · "))
            .appFont(.caption).foregroundStyle(BandText.secondary).lineLimit(2)
    }

    // MARK: four figures

    private func metrics(_ data: DepotData, wide: Bool) -> some View {
        let (from, to) = model.depotPeriodRange
        return DepotMetricGrid(
            tiles: DepotKPIs.securities(assets: data.assets, transactions: data.transactions, currency: currency,
                                        periodTitle: model.depotPeriodTitle, from: from, to: to,
                                        showDistributions: { model.depotTab = .distributions }),
            wide: wide)
    }

    // MARK: positions

    @ViewBuilder
    private func positionsTab(_ data: DepotData, wide: Bool) -> some View {
        heldPositions(data, wide: wide)
        let sold = data.soldPositions.map { SoldPosition(accountId: account.id, value: $0) }.filter { $0.matches(query) }
        if !sold.isEmpty, DepotComposition.effective(compositionFilter, in: data.assets) == nil {
            SoldPositionsSection(positions: sold) { historyRequest = PriceHistoryRequest(position: $0.value, account: $0.accountId) }
        }
    }

    @ViewBuilder
    private func heldPositions(_ data: DepotData, wide: Bool) -> some View {
        let positions = DepotPosition.make(data.assets)
        let shown = shownPositions(data)
        let crypto = model.isCrypto(account.id)
        if crypto { CryptoHoldingBar(accountId: account.id) }
        if data.assets.isEmpty {
            ContentUnavailableView(
                "Keine Positionen",
                systemImage: crypto ? "bitcoinsign.circle" : "chart.line.uptrend.xyaxis",
                description: crypto
                    ? Text("„Position hinzufügen …“ trägt Kürzel und Stückzahl ein.")
                    : Text("Positionen kommen mit dem nächsten Abruf. Wertpapiergeschäfte stehen unter „Aktivitäten“, Geldbewegungen als Buchungen im Verrechnungskonto.")
            )
            .padding(.top, 30)
        } else {
            if shown.isEmpty {
                ContentUnavailableView(
                    "Keine Treffer",
                    systemImage: "magnifyingglass",
                    description: Text("Keine Position passt zu „\(redaction.masking(query))“.")
                )
                .padding(.top, 20)
            } else {
                let table = DepotPositionsTable(positions: shown, totalCount: positions.count, sort: $sort, wide: wide,
                                    currency: currency, onClassify: { editingClassification = $0 },
                                    copyAll: { model.copyHoldings(positions.map(\.clipboardLine).joined(separator: "\n")) })
                    .priceHistory(available: { PriceHistoryRequest(position: $0, accounts: []) != nil },
                                  open: { historyRequest = PriceHistoryRequest(position: $0, accounts: [account.id]) })
                    .activities(show: { p in
                        query = p.identifier
                        activityFilter = .all
                        activityYear = nil
                        model.depotTab = .activities
                    })
                if crypto {
                    // the positions are kept by hand: their purchase price is part of the position
                    table.ownPositions(edit: { model.cryptoStore.editor = .edit(accountId: account.id, $0) },
                                       delete: { model.cryptoStore.deleting = .edit(accountId: account.id, $0) })
                } else {
                    table.purchasePrice { p in
                        purchaseRequest = PurchasePriceRequest(accountId: account.id, isin: p.holding.isin, wkn: p.holding.wkn,
                                                               name: p.displayName, currency: currency, basis: p.basis,
                                                               currentCents: p.holding.purchasePriceCents)
                    }
                }
            }
        }
    }

    // MARK: composition and history

    @ViewBuilder
    private func analysisSection(_ data: DepotData) -> some View {
        Text("Aktueller Bestand · unabhängig vom gewählten Zeitraum")
            .appFont(.caption).foregroundStyle(BandText.secondary)
            .padding(.horizontal, 4)
        analysis(data)
    }

    @ViewBuilder
    private func analysis(_ data: DepotData) -> some View {
        AssetCompositionCard(assets: data.assets, currency: currency, mode: $compositionMode, filter: $compositionFilter,
                             expandedKey: ViewLayout.depotCompositionKey, displayKey: "depotCompositionDisplay")
    }

    /// The depot's valuation history for the header chart: the values the core holds (the bank's own
    /// reports at each fetch, imported values), cut to the selected period. Before its first value
    /// the depot has none: nothing is drawn there, and nothing is derived from bookings.
    private var valuationHistory: AssetValueChart.Content {
        guard let data else { return .loading }
        return DepotValueHistory.chartContent(data.valuePoints, period: model.depotPeriodRange)
    }

    // MARK: activities

    /// The savings plans of this depot over the period, in the same grid as "Sparpläne & Investitionen", beside how
    /// the monthly rate splits over the plans. The grid shows as many months of the period as fit (12, 9 or
    /// 6; iPhone 4), the newest first; the arrows page through the rest of the period.
    @ViewBuilder
    private func plansTab(_ data: DepotData) -> some View {
        if data.plansKey != DepotPlans.key(model.depotPeriodRange) {
            DelayedLoadingIndicator().frame(maxWidth: .infinity).padding(.top, 30)
        } else if let all = data.plans, !all.plans.isEmpty {
            if DepotPlans.matching(all, query: query).plans.isEmpty {
                ContentUnavailableView("Keine Treffer", systemImage: "magnifyingglass",
                                       description: Text("Kein Sparplan passt zu „\(redaction.masking(query))“."))
                    .padding(.top, 30)
            } else {
                ViewThatFits(in: .horizontal) {
                    ForEach(planGridSizes, id: \.self) { size in
                        HStack(alignment: .top, spacing: 14) {
                            planGrid(all, size: size).fixedSize(horizontal: true, vertical: false)
                            DepotPlanShareCard(dashboard: all, currency: currency).frame(minWidth: 260)
                        }
                    }
                    VStack(alignment: .leading, spacing: 14) {
                        planGrid(all, size: planGridSizes.last ?? 6)
                        DepotPlanShareCard(dashboard: all, currency: currency)
                    }
                }
            }
        } else {
            ContentUnavailableView("Keine Sparpläne erkannt", systemImage: "calendar.badge.clock",
                                   description: Text("In diesem Zeitraum wurden keine wiederkehrenden Sparplan-Käufe erkannt. Sparplan-Ausführungen erscheinen hier, sobald das Depot sie liefert."))
                .padding(.top, 30)
        }
    }

    /// One page of the grid with the months it shows ("Juli 26 – Dez. 26 von Jan. 25 – Dez. 26") and the arrows.
    private func planGrid(_ all: InvestmentDashboard, size: Int) -> some View {
        let page = DepotPlans.page(all.months, size: size, back: planGridBack)
        var shown = DepotPlans.matching(all, query: query)
        shown.months = page.shown
        func range(_ m: [String]) -> String {
            "\(DateText.monthLabel(m.first ?? "")) – \(DateText.monthLabel(m.last ?? ""))"
        }
        return VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                Text(page.shown.count < all.months.count
                     ? String(localized: "\(range(page.shown)) von \(range(all.months))") : range(all.months))
                    .appFont(.caption, monospacedDigit: true).foregroundStyle(Theme.secondary)
                Spacer(minLength: 8)
                if page.earlier || page.later {
                    Button { planGridBack = page.back + page.shown.count } label: { Image(systemName: "chevron.left") }
                        .disabled(!page.earlier)
                        .help("Frühere Monate")
                        .accessibilityLabel(Text("Frühere Monate"))
                    Button { planGridBack = max(page.back - page.shown.count, 0) } label: { Image(systemName: "chevron.right") }
                        .disabled(!page.later)
                        .help("Spätere Monate")
                        .accessibilityLabel(Text("Spätere Monate"))
                }
            }
            .buttonStyle(.borderless)
            PlanGrid(dashboard: shown, currency: currency, showsCaption: false)
        }
    }

    @ViewBuilder
    private func activitiesTab(_ data: DepotData, wide: Bool) -> some View {
        let shown = shownActivities(data)
        if model.connections.first(where: { $0.id == account.connectionId })?.readsDepotStatements == true {
            DepotStatementsBar(
                lastApproval: approvals.last { $0.accountId == account.id && $0.vaultRevision == model.vaultRevision },
                busy: decidingDrafts, undo: undo, add: addStatements,
                failed: { model.showError(String(localized: "Beleg konnte nicht importiert werden"), $0.localizedDescription) })
        }
        if !data.drafts.isEmpty {
            DepotDraftsCard(drafts: data.drafts, busy: decidingDrafts,
                            approve: { decide($0, approve: true) },
                            reject: { decide([$0], approve: false) },
                            showDocument: { showDocument($0.documentId) })
        }
        DepotActivitiesView(all: data.transactions, shown: shown, filter: $activityFilter, year: $activityYear, export: { exportCSV(data) }, sort: $activitySort, query: query,
                            periodTitle: model.depotPeriodTitle, wide: wide, revealedID: revealedActivity?.id,
                            documents: data.documents, showDocument: showDocument)
    }

    /// Stores the user's decision; the reload then shows the drafts left and the new activities.
    private func decide(_ drafts: [SecurityDraft], approve: Bool) {
        let id = account.id, chosen = drafts.map(\.transaction.externalId), revision = model.vaultRevision
        decidingDrafts = true
        Task {
            defer { decidingDrafts = false }
            do {
                // only what this step approved: another device may have decided on some meanwhile
                let approved: [String]? = try await model.vaultOffMain { vault in
                    if approve { return try vault.approveSecurityDrafts(accountId: id, externalIds: chosen) }
                    _ = try vault.rejectSecurityDrafts(accountId: id, externalIds: chosen)
                    return []
                }
                guard let approved else { return }
                if !approved.isEmpty {
                    approvals.append(DraftApproval(accountId: id, vaultRevision: revision, activities: approved))
                }
            } catch {
                model.toast = describe(error)
            }
            reloadToken += 1
        }
    }

    private func undo(_ approval: DraftApproval) {
        guard approval.vaultRevision == model.vaultRevision else { return }
        decidingDrafts = true
        Task {
            defer { decidingDrafts = false }
            do {
                let count = try await model.vaultOffMain {
                    try $0.undoSecurityDraftApproval(accountId: approval.accountId, externalIds: approval.activities)
                }
                guard count != nil else { return }
                approvals.removeAll { $0 == approval }
            } catch {
                model.toast = describe(error)
            }
            reloadToken += 1
        }
    }

    private func addStatements(_ urls: [URL]) {
        let id = account.id
        decidingDrafts = true
        Task {
            defer { decidingDrafts = false }
            await model.importDepotStatements(urls, account: id)
        }
    }

    private func showDocument(_ id: Int64) {
        Task {
            let found = try? await model.vaultOffMain { vault in
                try vault.listAllDocuments(filter: DocumentFilter(accountId: nil, docType: nil, search: nil, unlinkedOnly: false, connectionId: nil)).first { $0.id == id }
            }
            draftDocument = found.flatMap { $0 } ?? nil
            // deleted meanwhile: its button goes
            if draftDocument == nil { reloadToken += 1 }
        }
    }
}
