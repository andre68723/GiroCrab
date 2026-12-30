import Foundation
import PDFKit
import SwiftUI
import GiroCrabCore

extension AppModel {
    // MARK: - PDF statements & document folder (GitHub #57)

    private static let mirrorDirKey = "documents.mirrorDir"

    /// Suggested mirror folder: iCloud Drive/GiroCrab/Kontoauszüge (if iCloud Drive exists).
    static var suggestedMirrorURL: URL? {
        #if os(macOS)
        let docs = FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent("Library/Mobile Documents/com~apple~CloudDocs", isDirectory: true)
        guard FileManager.default.fileExists(atPath: docs.path) else { return nil }
        return mirrorURL(in: docs)
        #else
        return nil
        #endif
    }

    /// A test copy (`AppVariant`) suggests its own folder, never the official app's sync folder.
    static func mirrorURL(in cloudDocs: URL, isTest: Bool = AppVariant.isTest) -> URL {
        cloudDocs.appendingPathComponent("\(AppVariant.folderName(isTest: isTest))/Kontoauszüge", isDirectory: true)
    }

    /// Turns the document folder on (all documents are copied once) or off.
    func setDocumentMirror(_ url: URL?) {
        if VaultKeyManager.isThrowAwayRun { return } // the folder is the installed app's choice
        if let url {
            documentMirrorPath = url.path
            AppDefaults.store.set(url.path, forKey: Self.mirrorDirKey)
            // Creating the folder (iCloud Drive can be slow) and resetting the
            // copy markers (vault mutex) stay off the main thread. `mirrorRunning`
            // keeps syncs from starting a copy in between.
            let vault = self.vault
            mirrorRunning = true
            Task { @MainActor [weak self] in
                let failure: Error? = await Task.detached(priority: .userInitiated) { () -> Error? in
                    try? FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
                    do { try vault?.resetDocumentMirror(); return nil } catch { return error }
                }.value
                guard let self else { return }
                mirrorRunning = false
                mirrorAgain = false  // the copy below covers what was requested meanwhile
                if let failure { errorMessage = describe(failure) }
                // Switched off or changed again while resetting: nothing to copy here.
                guard documentMirrorPath == url.path else { return }
                mirrorDocumentsIfEnabled()
            }
        } else {
            documentMirrorPath = nil
            documentMirrorStatus = nil
            AppDefaults.store.removeObject(forKey: Self.mirrorDirKey)
        }
    }

    /// Copies documents that are not in the folder yet (after syncs, imports, drops).
    /// A request during a run is not dropped: one more run follows it (#1742), so a document
    /// that arrived in between does not wait for the next trigger.
    func mirrorDocumentsIfEnabled() {
        guard let vault, let dir = documentMirrorPath, !isDemo else { return }
        guard !mirrorRunning else { mirrorAgain = true; return }
        mirrorRunning = true
        Task { @MainActor [weak self] in
            let result: Result<UInt32, Error> = await Task.detached(priority: .utility) {
                Result { try vault.mirrorNewDocuments(destDir: dir) }
            }.value
            guard let self else { return }
            mirrorRunning = false
            defer {
                if mirrorAgain {
                    mirrorAgain = false
                    mirrorDocumentsIfEnabled()
                }
            }
            switch result {
            case .success(let n):
                let time = Date().formatted(date: .omitted, time: .shortened)
                documentMirrorStatus = n == 0
                    ? String(localized: "Aktuell (geprüft \(time))")
                    : String(localized: "\(n) Dokument(e) gesichert (\(time))")
            case .failure(let e):
                documentMirrorStatus = describe(e)
            }
        }
    }

    func autoStatements(_ account: Account) -> Bool {
        guard let vault else { return false }
        return (try? vault.autoStatementsEnabled(accountId: account.id)) ?? false
    }

    func setAutoStatements(_ account: Account, _ on: Bool) {
        guard let vault else { return }
        runCore { try vault.setAutoStatements(accountId: account.id, enabled: on) }
    }

    /// comdirect via FinTS: also fetch the Postbox through comdirect's API (#838).
    func comdirectPostboxEnabled(_ connectionID: Int64) -> Bool {
        (try? vault?.comdirectPostboxEnabled(connectionId: connectionID)) ?? false
    }

    func setComdirectPostbox(_ connectionID: Int64, _ on: Bool) {
        guard let vault else { return }
        runCore { try vault.setComdirectPostbox(connectionId: connectionID, enabled: on) }
    }

    func c24AllAccounts(_ connectionID: Int64) -> Bool {
        (try? vault?.c24AllAccounts(connectionId: connectionID)) ?? false
    }

    func setC24AllAccounts(_ connectionID: Int64, _ all: Bool) {
        guard let vault else { return }
        runCore { try vault.setC24AllAccounts(connectionId: connectionID, all: all) }
    }

    /// "Postbox jetzt abrufen": syncs the login with the Postbox, however recent the last fetch.
    func fetchComdirectPostbox(_ connection: BankConnection) {
        guard syncingConnectionID == nil else { return }
        requestSync(connection, by: .user, targets: SyncTargets(postboxConnectionID: connection.id))
    }

    // MARK: - Belege & Postbox

    func accountDocuments(_ accountID: Int64) -> [DocumentInfo] {
        _ = documentsVersion
        let f = DocumentFilter(accountId: accountID, docType: nil, search: nil, unlinkedOnly: false, connectionId: nil)
        return (try? vault?.listAllDocuments(filter: f)) ?? []
    }

    /// Connections whose bank delivers documents but whose retrieval is switched off, for the whole
    /// list or (`accountFilter`) the one account on screen. "Belege & Postbox" explains why nothing new comes.
    func connectionsWithDocumentsOff(accountFilter: Int64?, connectionFilter: Int64? = nil) -> [BankConnection] {
        var ids: Set<Int64>?
        if let accountFilter {
            guard accountFilter != Self.documentsWithoutAccount else { return [] }
            guard let cid = accountsByID[accountFilter]?.connectionId else { return [] }
            ids = [cid]
        } else if let connectionFilter {
            guard connectionFilter != Self.documentsWithoutAccount else { return [] }
            ids = [connectionFilter]
        }
        return connections.filter { c in
            (ids?.contains(c.id) ?? true) && documentsOffConnectionIDs.contains(c.id)
        }
    }

    #if os(macOS)
    /// Only live accounts of the filtered login can fetch. Imported accounts of the same
    /// bank may be in the document list too, but cannot start a sync (#3137).
    var documentStatementAccounts: [Account] {
        guard isUnlocked, documentsScope != .receipts else { return [] }
        let logins = Set(connections.map(\.id))
        return accountMenuSections.flatMap(\.accounts).filter { account in
            guard let id = account.connectionId, logins.contains(id), !account.isArchived,
                  documentsConnectionFilter == nil || documentsConnectionFilter == id,
                  documentsAccountFilter == nil || documentsAccountFilter == account.id else { return false }
            return canFetchStatements(account)
        }
    }

    enum StatementRoute: Equatable, Sendable {
        case sync
        case postbox(URL)
    }

    /// Missing or deleted logins must not fall through to a FinTS sync or block other logins.
    func statementRoutes(for ids: Set<Int64>) async -> [Int64: StatementRoute] {
        guard !ids.isEmpty else { return [:] }
        return (try? await vaultOffMain { vault in
            var routes: [Int64: StatementRoute] = [:]
            for id in ids {
                do {
                    if let address = try vault.postboxWebUrl(connectionId: id) {
                        routes[id] = URL(string: address).map(StatementRoute.postbox)
                    } else {
                        routes[id] = .sync
                    }
                } catch { continue }
            }
            return routes
        }) ?? [:]
    }
    #endif

    private func c24Connection(_ account: Account) -> BankConnection? {
        connections.first { $0.id == account.connectionId && connectionKey($0) == "enablebanking:DE:C24" }
    }

    func canFetchStatements(_ account: Account) -> Bool {
        // BHW loans have statements in the mailbox too (annual statement of the loan).
        guard let c = account.connector, account.kind != .loan || c == .bhw else { return false }
        // switched off per connection (bank connection dialog): the core would refuse it
        if let cid = account.connectionId, documentsOffConnectionIDs.contains(cid) { return false }
        if c24Connection(account) != nil { return !account.isArchived }
        if c == .advanzia {
            return !isDemo && account.connectionId != nil
                && (account.kind == .creditCard || account.kind == .savings) && !account.isArchived
        }
        return [.volksbankKasselGoettingen, .direkt1822, .finTsGeneric, .easybank, .fordMoney, .opelDirektbank, .bhw, .hanseaticBank, .ffb, .volkswagenBank].contains(c)
    }

    /// BHW mailbox PDFs whose mailbox entry names no listed contract are stored without
    /// an account; their text layer (PDFKit, which reads fonts the core's extractor cannot)
    /// names the contract. Returns how many moved to an account and how many could not be
    /// read or written (a PDF without text, or whose text names no contract, is no failure).
    func placeBhwDocuments() async -> (placed: Int, failed: Int) {
        guard let pin = pinVault() else { return (0, 0) }
        let result = try? await pin.run { vault -> (placed: Int, failed: Int) in
            var placed = 0
            var failed = 0
            for id in try vault.bhwUnplacedDocuments() {
                // One failing document does not stop the others.
                do {
                    let data = try vault.getDocumentBytes(docId: id)
                    guard let text = PDFDocument(data: data)?.string, !text.isEmpty else { continue }
                    if try vault.placeBhwDocument(docId: id, text: text) != nil { placed += 1 }
                } catch {
                    failed += 1
                }
            }
            return (placed, failed)
        }
        return result ?? (0, 1)
    }

    /// Explicit "Kontoauszüge abrufen": regular syncs never fetch statements (speed, no extra TAN).
    func fetchStatements(for account: Account, months: UInt8 = 0) {
        guard syncingConnectionID == nil,
              let cid = account.connectionId,
              let connection = connections.first(where: { $0.id == cid }) else { return }
        // C24 books through Enable Banking, its statements come from the web banking
        if c24Connection(account) != nil {
            if !comdirectPostboxEnabled(cid) { setComdirectPostbox(cid, true) }
            fetchComdirectPostbox(connection)
            return
        }
        if connection.connector == .advanzia {
            guard let pin = pinVault() else { return }
            withFreshBankingPolicy { [self] in
                guard isCurrent(pin) else { return }
                if let gate = bankingGate(for: connection) { showError(gate.title, gate.detail) }
                else if advanziaWorkflow == nil && syncingConnectionID == nil {
                    startAdvanzia(connection, by: .user, statementAccount: account.id, months: months)
                }
            }
            return
        }
        // its button is off from now on; an open prompt still needs what it was opened for
        if promptedLogin == nil { statementsAccountID = account.id }
        requestSync(connection, by: .user, targets: SyncTargets(statementsAccountID: account.id,
                                                                statementsCountBefore: accountDocuments(account.id).count))
    }

    /// Private folder (0700) for the decrypted QuickLook copies.
    nonisolated static var quickLookDirectory: URL {
        FileManager.default.temporaryDirectory.appendingPathComponent("GiroCrab-QuickLook", isDirectory: true)
    }

    /// Deletes every decrypted QuickLook copy (lock, quit, next launch).
    public nonisolated static func removeQuickLookFiles() {
        try? FileManager.default.removeItem(at: quickLookDirectory)
    }

    /// Quit: the decrypted copies go too (launch cleans up after a crash). Both
    /// entry points (SwiftPM and Xcode target) share this, so it lives here.
    static let quickLookCleanupObserver: NSObjectProtocol = {
        #if os(macOS)
        let name = NSApplication.willTerminateNotification
        #else
        let name = UIApplication.willTerminateNotification
        #endif
        return NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { _ in
            AppModel.removeQuickLookFiles()
        }
    }()

    /// Creates the QuickLook folder owner-only; refuses a symlink or a
    /// folder of another user in its place.
    private nonisolated static func preparedQuickLookDirectory() -> URL? {
        let fm = FileManager.default
        let dir = quickLookDirectory
        var st = Darwin.stat()
        if lstat(dir.path, &st) == 0 {
            guard (st.st_mode & S_IFMT) == S_IFDIR, st.st_uid == getuid() else { return nil }
            if st.st_mode & 0o077 != 0 { chmod(dir.path, 0o700) }
            return dir
        }
        do {
            try fm.createDirectory(at: dir, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
            return dir
        } catch {
            return nil
        }
    }

    func documents(for booking: Booking) -> [DocumentInfo] {
        _ = documentsVersion
        return (try? vault?.listDocumentsForBooking(bookingId: booking.id)) ?? []
    }

    func allDocuments(search: String = "", unlinkedOnly: Bool = false, accountId: Int64? = nil, connectionId: Int64? = nil, scope: DocumentsScope = .all) -> [DocumentInfo] {
        _ = documentsVersion
        let withoutAccount = accountId == Self.documentsWithoutAccount || connectionId == Self.documentsWithoutAccount
        let f = DocumentFilter(accountId: accountId == Self.documentsWithoutAccount ? nil : accountId, docType: nil, search: search.isEmpty ? nil : search,
                               unlinkedOnly: unlinkedOnly, connectionId: connectionId == Self.documentsWithoutAccount ? nil : connectionId)
        return ((try? vault?.listAllDocuments(filter: f)) ?? [])
            .filter { scope.includes($0) && (!withoutAccount || $0.accountId == nil) }
    }

    /// Bank connections to offer in the "Belege & Postbox" filter: those with at least one account.
    var documentsFilterConnections: [BankConnection] {
        let used = Set(accountsByID.values.compactMap(\.connectionId))
        return connections.filter { used.contains($0.id) }
    }

    /// The account menu of "Belege & Postbox", narrowed to the chosen bank connection (#1042).
    /// Archived (hidden) accounts are left out when they have no documents (#2015): those with
    /// documents stay, or their statements could only be found under "Alle Konten" (#2714).
    var documentsAccountSections: [AccountMenuSection] {
        let cid = documentsConnectionFilter.flatMap { $0 == Self.documentsWithoutAccount ? nil : $0 }
        // its own accounts and imported ones of the same bank (#2714), as the list counts them
        let ofConnection = cid.map(documentsConnectionAccountIDs)
        return accountMenuSections.compactMap { section in
            let accounts = section.accounts.filter {
                ($0.id == documentsAccountFilter || !$0.isArchived || documentAccountIDs.contains($0.id))
                    && (ofConnection?.contains($0.id) ?? true)
            }
            return accounts.isEmpty ? nil : AccountMenuSection(id: section.id, title: section.title, accounts: accounts)
        }
    }

    /// Picks the bank connection of the document list. An account filter that does not belong to it
    /// (or "Ohne Konto") is reset, otherwise the list would be empty.
    func selectDocumentsConnection(_ id: Int64?) {
        documentsConnectionFilter = id
        guard let id, let account = documentsAccountFilter else { return }
        if id == Self.documentsWithoutAccount || !documentsConnectionAccountIDs(id).contains(account) {
            documentsAccountFilter = nil
        }
    }

    /// The accounts "Belege & Postbox" counts to bank connection `id`: its own and imported ones
    /// of the same bank without a connection (#2714). A small query on the accounts table.
    func documentsConnectionAccountIDs(_ id: Int64) -> Set<Int64> {
        Set((try? vault?.documentConnectionAccountIds(connectionId: id)) ?? [])
    }

    func documentData(_ doc: DocumentInfo) -> Data? {
        try? vault?.getDocumentBytes(docId: doc.id)
    }

    /// The documents of bookings dragged into another app (`BookingDragItem`), read off the main
    /// thread when that app asks for them. Booking ids are per vault: `pin` is the vault the
    /// drag started in, and nothing is read unless it is still the open one (before and after
    /// reading). Stops before `BookingDragExport.documentByteLimit`; a document that cannot be
    /// read is left out, the others still come along.
    func dragDocuments(for bookingIDs: [Int64], from pin: VaultPin?) async -> [Int64: [BookingDragExport.Document]] {
        guard !bookingIDs.isEmpty, let pin, isCurrent(pin) else { return [:] }
        let limit = BookingDragExport.documentByteLimit
        let read = try? await pin.run { vault -> [Int64: [BookingDragExport.Document]] in
            var out: [Int64: [BookingDragExport.Document]] = [:]
            var total = 0
            for id in bookingIDs {
                for doc in (try? vault.listDocumentsForBooking(bookingId: id)) ?? [] {
                    guard total + Int(doc.sizeBytes) <= limit else { return out }
                    guard let bytes = try? vault.getDocumentBytes(docId: doc.id) else { continue }
                    total += bytes.count
                    out[id, default: []].append(BookingDragExport.Document(
                        fileName: doc.fileName, mimeType: doc.mimeType,
                        title: doc.title.isEmpty ? nil : doc.title, data: bytes))
                }
            }
            return out
        }
        guard isCurrent(pin) else { return [:] }
        return read ?? [:]
    }

    #if os(macOS)
    /// What a booking row drags: the row, or the multiple selection it belongs to, with the
    /// documents of those that have any, from the vault open now (`dragDocuments`).
    func dragItem(for booking: Booking) -> BookingDragItem {
        let pin = pinVault()
        return BookingDragItem(bookings: categorizeTargets(for: booking), accounts: accountsByID,
                               allowed: { [weak self] in self?.exportAllowed == true }) { [weak self] ids in
            await self?.dragDocuments(for: ids, from: pin) ?? [:]
        }
    }
    #endif

    /// Marks documents read or unread (opened in the list, or by hand).
    func markDocumentsSeen(_ ids: [Int64], seen: Bool) {
        guard let vault, !ids.isEmpty else { return }
        runCore {
            _ = try vault.markDocumentsSeen(docIds: ids, seen: seen)
            unseenDocumentCount = Int(try vault.unseenDocumentCount())
        }
        documentsVersion += 1
    }

    /// Marks every unread document read (sidebar: „Belege & Postbox“).
    func markAllDocumentsSeen() {
        guard let vault else { return }
        runCore {
            _ = try vault.markAllDocumentsSeen(accountId: nil)
            unseenDocumentCount = Int(try vault.unseenDocumentCount())
        }
        documentsVersion += 1
    }

    func resortPortalDocuments(_ id: Int64) async {
        guard let pin = pinVault() else { return }
        do {
            let result = try await pin.run { try $0.resortPortalDocuments(connectionId: id) }
            guard isCurrent(pin) else { return }
            let message = String(localized: "\(Int(result.resorted)) Dokumente neu einsortiert · \(Int(result.linked)) Buchungen verknüpft")
                + (result.drafts > 0 ? " · " + String(localized: "\(Int(result.drafts)) Vorschläge für Depot-Aktivitäten") : "")
            showToast(message)
            logSync(connectionID: id, source: .manual, outcome: .ok, message: message)
            if result.resorted > 0 || result.linked > 0 || result.drafts > 0 { documentsChanged() }
        } catch {
            guard isCurrent(pin) else { return }
            let message = describe(error)
            toast = message
            logSync(connectionID: id, source: .manual, outcome: .error, message: message)
        }
    }

    private func documentsChanged() {
        documentsVersion += 1
        reloadBookings()
    }

    /// Dropped onto a booking row / the inspector drop zone. Takes files only:
    /// a dragged booking (`BookingDrag`) and a web link also arrive as URLs.
    /// False when there is no file to attach.
    @discardableResult
    func attach(_ urls: [URL], to booking: Booking) -> Bool {
        let urls = urls.filter(\.isFileURL)
        guard let vault, !urls.isEmpty else { return false }
        var n = 0
        for url in urls {
            let ok = url.startAccessingSecurityScopedResource()
            defer { if ok { url.stopAccessingSecurityScopedResource() } }
            guard let data = try? Data(contentsOf: url) else { continue }
            runCore { _ = try vault.attachDocumentToBooking(bookingId: booking.id, fileName: url.lastPathComponent, bytes: data); n += 1 }
        }
        if n > 0 {
            showToast(String(localized: "\(n) Belege an „\(booking.merchantName)“ angehängt"), hiding: [booking.merchantName])
        }
        documentsChanged()
        return true
    }

    /// Dropped anywhere: Rust matches amount/date/merchant (with PDFKit/Vision text as hint).
    /// With `account` (the one chosen in "Belege & Postbox", #1967) only its bookings are
    /// candidates and an unmatched file stays on it. Files only, as in `attach`; false when there is none.
    @discardableResult
    func dropAnywhere(_ urls: [URL], account: Int64? = nil) -> Bool {
        let urls = urls.filter(\.isFileURL)
        guard !urls.isEmpty, let pin = pinVault() else { return false }
        let account = account == Self.documentsWithoutAccount ? nil : account
        Task {
            var linked: [String] = []
            var unmatched = 0
            var failure: Error?
            for url in urls {
                let ok = url.startAccessingSecurityScopedResource()
                defer { if ok { url.stopAccessingSecurityScopedResource() } }
                guard let data = try? Data(contentsOf: url) else { continue }
                let fileName = url.lastPathComponent
                let text = await ReceiptText.extract(data: data, fileName: fileName)
                do {
                    // Parses the PDF and scores every booking: too slow for the main thread.
                    if let hit = try await pin.run({ try $0.autoMatchDocumentForAccount(fileName: fileName, bytes: data, textHint: text, accountId: account) }) {
                        linked.append(hit)
                    } else {
                        unmatched += 1
                    }
                } catch {
                    failure = error
                }
            }
            guard isCurrent(pin) else { return }
            if let failure {
                showError(String(localized: "Beleg konnte nicht zugeordnet werden"), describe(failure))
            }
            if !linked.isEmpty {
                showToast(String(localized: "Beleg zugeordnet: \(linked.joined(separator: ", "))"), hiding: linked)
            } else if unmatched > 0 {
                if let name = account.flatMap({ accountsByID[$0]?.name }) {
                    showToast(String(localized: "Kein passender Umsatz gefunden – beim Konto „\(name)“ abgelegt"), hiding: [name])
                } else {
                    showToast(String(localized: "Kein passender Umsatz gefunden – in „Belege & Postbox“ abgelegt"))
                }
            }
            documentsChanged()
        }
        return true
    }

    /// "Belege importieren …" of a depot: stores the PDFs there and reads their activities at once (#2250).
    func importDepotStatements(_ urls: [URL], account: Int64) async {
        guard !urls.isEmpty, let pin = pinVault() else { return }
        var results: [StatementImport] = []
        var failure: Error?
        for url in urls {
            let ok = url.startAccessingSecurityScopedResource()
            defer { if ok { url.stopAccessingSecurityScopedResource() } }
            do {
                results.append(try await pin.run {
                    try $0.importDepotStatement(accountId: account, fileName: url.lastPathComponent, bytes: Data(contentsOf: url))
                })
            } catch {
                failure = error
            }
        }
        guard isCurrent(pin) else { return }
        if let failure {
            showError(String(localized: "Beleg konnte nicht importiert werden"), describe(failure))
        }
        if !results.isEmpty { showToast(Self.importSummary(results)) }
        documentsChanged()
    }

    static func importSummary(_ results: [StatementImport]) -> String {
        func count(_ kind: StatementImport) -> Int { results.filter { $0 == kind }.count }
        let drafts = count(.draft), other = count(.otherDepot), none = count(.noDraft), stored = count(.alreadyStored)
        return [
            drafts > 0 ? String(localized: "\(drafts) neue Vorschläge") : nil,
            other > 0 ? String(localized: "\(other) Vorschläge bei einem anderen Depot") : nil,
            none > 0 ? String(localized: "\(none) Belege ohne Vorschlag") : nil,
            stored > 0 ? String(localized: "\(stored) Belege schon vorhanden") : nil,
        ].compactMap { $0 }.joined(separator: " · ")
    }

    /// An address GiroCrab links as a receipt: `http` or `https`, nothing else (#590).
    nonisolated static func isWebLink(_ url: URL) -> Bool {
        ["http", "https"].contains(url.scheme?.lowercased() ?? "")
    }

    /// Links a receipt that stays in the user's own archive to `booking` (#590): only its
    /// address, a title (empty: derived from the address) and the booking's date are stored,
    /// and GiroCrab never loads the address. False when the core refused it (shown as error).
    @discardableResult
    func attachLink(_ address: String, title: String = "", to booking: Booking) -> Bool {
        guard let vault else { return false }
        var linked = false
        runCore {
            _ = try vault.attachDocumentLink(bookingId: booking.id, url: address.trimmingCharacters(in: .whitespacesAndNewlines), title: title)
            linked = true
        }
        guard linked else { return false }
        showToast(String(localized: "Link an „\(booking.merchantName)“ angehängt"), hiding: [booking.merchantName])
        documentsChanged()
        return true
    }

    /// The address of a linked receipt, nil for a stored file (or an address that is not `http(s)`).
    func linkURL(_ doc: DocumentInfo) -> URL? {
        guard !doc.linkUrl.isEmpty, let url = URL(string: doc.linkUrl), Self.isWebLink(url) else { return nil }
        return url
    }

    /// Opens a linked receipt in the default browser.
    func openLink(_ doc: DocumentInfo) {
        guard let url = linkURL(doc) else { return }
        #if os(macOS)
        NSWorkspace.shared.open(url)
        #else
        UIApplication.shared.open(url)
        #endif
    }

    func copyLink(_ doc: DocumentInfo) {
        guard let url = linkURL(doc) else { return }
        #if os(macOS)
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(url.absoluteString, forType: .string)
        #else
        UIPasteboard.general.url = url
        #endif
        showToast(String(localized: "Link kopiert"))
    }

    func deleteDocument(_ doc: DocumentInfo) {
        guard let vault else { return }
        runCore { try vault.deleteDocument(docId: doc.id) }
        documentsChanged()
    }

    func linkDocument(_ doc: DocumentInfo, to booking: Booking?) {
        guard let vault else { return }
        var linked = false
        runCore { try vault.linkDocument(docId: doc.id, bookingId: booking?.id); linked = true }
        documentsChanged()
        if linked && booking == nil { showToast(String(localized: "Zuordnung aufgehoben")) }
    }

    /// Moves a document to another account, or to none (#838).
    func setDocumentAccount(_ doc: DocumentInfo, _ accountID: Int64?) {
        guard let vault else { return }
        runCore { try vault.setDocumentAccount(docId: doc.id, accountId: accountID) }
        documentsChanged()
    }

    /// Several documents at once (#1968): one job off the main thread, then one reload. Every document
    /// is tried; one that fails does not stop the others, and the first error is shown afterwards.
    /// Deleting takes the vault the user confirmed for (`pin`, taken at the tap): when it is no longer
    /// open, nothing is deleted (silently: the confirmed documents are gone with their vault).
    func deleteDocuments(_ ids: [Int64], in pin: VaultPin?) async {
        await changeDocuments(ids, in: pin) { try $0.deleteDocument(docId: $1) }
    }

    /// For callers without a confirmation step: the vault open now.
    func deleteDocuments(_ ids: [Int64]) async {
        await deleteDocuments(ids, in: pinVault())
    }

    func unlinkDocuments(_ ids: [Int64]) async {
        if await changeDocuments(ids, in: pinVault(), { try $0.linkDocument(docId: $1, bookingId: nil) }) {
            toast = String(localized: "Zuordnung aufgehoben")
        }
    }

    func setDocumentsAccount(_ ids: [Int64], _ accountID: Int64?) async {
        await changeDocuments(ids, in: pinVault()) { try $0.setDocumentAccount(docId: $1, accountId: accountID) }
    }

    /// True when every document changed.
    @discardableResult
    private func changeDocuments(_ ids: [Int64], in pin: VaultPin?,
                                 _ change: @escaping @Sendable (Vault, Int64) throws -> Void) async -> Bool {
        // before any change: the vault the IDs belong to must still be the open one
        guard !ids.isEmpty, let pin, isCurrent(pin) else { return false }
        var done = true
        do {
            try await pin.run { vault in
                var failure: (any Error)?
                for id in ids {
                    do { try change(vault, id) } catch { if failure == nil { failure = error } }
                }
                if let failure { throw failure }
            }
        } catch {
            done = false
            if isCurrent(pin) { errorMessage = describe(error) }
        }
        guard isCurrent(pin) else { return false }
        documentsChanged()
        return done
    }

    /// Writes the document to a temp file and shows it in QuickLook; a linked receipt
    /// opens in the browser instead (it has no file).
    func quickLook(_ doc: DocumentInfo) {
        if linkURL(doc) != nil { return openLink(doc) }
        guard let url = writeTemporaryFile(for: doc) else { return }
        quickLookURL = url
    }

    #if os(macOS)
    /// Privacy mode or a locked vault: no decrypted copy leaves the app, whatever the menu says.
    private var documentFilesBlocked: Bool {
        !isUnlocked || UserDefaults.standard.bool(forKey: PrivacyMode.enabledKey)
    }

    /// Writes the document to the temp directory and reveals it in Finder.
    func showInFinder(_ doc: DocumentInfo) {
        guard !documentFilesBlocked, let url = writeTemporaryFile(for: doc) else { return }
        NSWorkspace.shared.activateFileViewerSelecting([url])
    }

    /// Writes the document to the temp directory and copies the file path to the pasteboard
    /// (without opening Finder or the document). The copy is deleted on lock and quit.
    func copyDocumentPath(_ doc: DocumentInfo) {
        guard !documentFilesBlocked, let url = writeTemporaryFile(for: doc) else { return }
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(url.path, forType: .string)
        showToast(String(localized: "Pfad kopiert"))
    }
    #endif

    /// Decrypts the document into an owner-only temp file; nil when it cannot be read or written.
    private func writeTemporaryFile(for doc: DocumentInfo) -> URL? {
        guard let data = documentData(doc) else { return nil }
        let ext = ["image/png": "png", "image/jpeg": "jpg", "image/heic": "heic"][doc.mimeType] ?? "pdf"
        _ = Self.quickLookCleanupObserver
        guard let dir = Self.preparedQuickLookDirectory() else { return nil }
        let url = dir.appendingPathComponent("GiroCrab-Beleg-\(doc.id).\(ext)")
        // Owner-only from the first byte: O_EXCL + O_NOFOLLOW, mode 0600.
        try? FileManager.default.removeItem(at: url)
        let fd = Darwin.open(url.path, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW, 0o600)
        guard fd >= 0 else { return nil }
        let written = data.withUnsafeBytes { buf -> Bool in
            var off = 0
            while off < buf.count {
                let n = Darwin.write(fd, buf.baseAddress! + off, buf.count - off)
                if n <= 0 { return false }
                off += n
            }
            return true
        }
        Darwin.close(fd)
        guard written else { try? FileManager.default.removeItem(at: url); return nil }
        return url
    }

    /// Exports the whole collection, or only the documents with `ids` (the list the user filtered).
    /// The year folders go straight into `folder`, or into `subfolder` inside it (the account).
    func exportAllDocuments(to folder: URL, ids: [Int64]? = nil, subfolder: String? = nil) {
        guard let vault else { return }
        let ok = folder.startAccessingSecurityScopedResource()
        defer { if ok { folder.stopAccessingSecurityScopedResource() } }
        runCore {
            let n = try vault.exportDocuments(destDir: folder.path, docIds: ids ?? [], subfolder: subfolder ?? "")
            let target = subfolder.map { "\(folder.lastPathComponent)/\($0)" } ?? folder.lastPathComponent
            showToast(String(localized: "\(n) Belege nach „\(target)“ exportiert"), hiding: [target])
        }
    }
}
