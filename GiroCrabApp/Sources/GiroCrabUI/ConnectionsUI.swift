import SwiftUI
import WebKit
import UniformTypeIdentifiers
import GiroCrabCore

// MARK: - PIN / login sheet before a sync

/// Asks for the PIN right before a sync. Trade Republic: the phone number is
/// editable here (normalised to +49…), and the in-app browser login is offered.
struct PinSheet: View {
    @Environment(AppModel.self) private var model
    @Environment(\.reportRedaction) private var redaction
    @Environment(\.dismiss) private var dismiss
    /// Shown inside the sync window: dismiss() would aim at that window.
    @Environment(\.inSyncRunWindow) private var inSyncRunWindow
    let connection: BankConnection
    @State private var login = ""
    @State private var secret = ""
    @State private var savePin = false

    private var isRah10: Bool { model.usesRah10(connection) }
    private var secretLabel: String { isRah10 ? "Passwort der Schlüsseldatei" : (bankCatalog().first { $0.kind == connection.connector }?.secretLabel ?? String(localized: "PIN")) }

    private var isTR: Bool { connection.connector == .tradeRepublic }
    /// BHW: the secret is first name, date of birth and postcode, not a PIN.
    private var isBhw: Bool { connection.connector == .bhw }

    var body: some View {
        let d = bankCatalog().first { $0.kind == connection.connector }
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 10) {
                SymbolTile(symbol: connection.sfSymbol, tint: connection.tint, size: 34)
                VStack(alignment: .leading) {
                    Text("Anmeldung bei \(redaction.masking(connection.displayName))").appFont(.headline)
                    Text(d?.protocol ?? "").appFont(.caption).foregroundStyle(Theme.secondary)
                }
                Spacer()
                SyncBatchProgressLabel()
            }
            if model.demoActive || connection.bankCode == "99999999" { DemoHintBanner(style: .credentials) { login = "demo"; secret = "12345" } }
            VStack(alignment: .leading, spacing: 4) {
                Text(d?.loginLabel ?? String(localized: "Anmeldung")).appFont(.caption).foregroundStyle(Theme.secondary)
                TextField(d?.loginLabel ?? String(localized: "Anmeldung"), text: $login)
                    .disabled(isRah10)
                    .textFieldStyle(.roundedBorder)
                    .autocorrectionDisabled()
                    .sensitive() // login names and card numbers
                    #if os(iOS)
                    .keyboardType(isTR ? .phonePad : .default)
                    #endif
                if isTR && !login.isEmpty {
                    let n = normalizePhoneNumber(input: login)
                    Text(n == login ? "Format korrekt (E.164)" : "Wird gesendet als \(redaction.masking(n))")
                        .appFont(.caption2).foregroundStyle(Theme.secondary)
                }
            }
            VStack(alignment: .leading, spacing: 4) {
                Text(secretLabel).appFont(.caption).foregroundStyle(Theme.secondary)
                SecureField(secretLabel, text: $secret)
                    .textFieldStyle(.roundedBorder)
                    .onSubmit(start)
                Toggle(isRah10 ? "Passwort im Tresor speichern" : isBhw ? "Anmeldedaten im Tresor speichern" : "PIN im Tresor speichern", isOn: $savePin)
                    .appFont(.caption)
                    .help("Verschlüsselt in der SQLCipher-Datenbank; beim nächsten Abruf wird nicht mehr gefragt.")
            }
            Text(isRah10
                 ? (savePin ? "Das Passwort wird verschlüsselt im Tresor gespeichert." : "Das Passwort wird nur für diesen Abruf verwendet.")
                 : isBhw
                 ? (savePin ? "Die Anmeldedaten werden verschlüsselt im Tresor gespeichert." : "Die Anmeldedaten werden nur für diesen Abruf verwendet und nie gespeichert.")
                 : (savePin ? "Die PIN wird verschlüsselt im Tresor gespeichert." : "Die PIN wird nur für diesen Abruf verwendet und nie gespeichert."))
                .appFont(.caption).foregroundStyle(Theme.secondary)
            if isTR {
                Divider()
                VStack(alignment: .leading, spacing: 6) {
                    Text("Anmeldung blockiert (HTTP 403/426)?").appFont(.caption, weight: .semibold)
                    Text("Melden Sie sich im eingebauten Browser-Fenster an. GiroCrab übernimmt danach die Sitzung (tr_session) für den Abruf.")
                        .appFont(.caption).foregroundStyle(Theme.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                    Button {
                        saveLoginIfChanged()
                        if !inSyncRunWindow { dismiss() }
                        model.pendingLogin = nil
                        model.webLoginConnection = currentConnection
                    } label: {
                        Label("Im Browser-Fenster anmelden …", systemImage: "safari")
                    }
                }
            }
            if connection.connector == .fnz {
                Divider()
                VStack(alignment: .leading, spacing: 6) {
                    Text("Direkt-Login nicht möglich?").appFont(.caption, weight: .semibold)
                    Text("Melden Sie sich im eingebauten Browser-Fenster an und geben Sie die Anmeldung in der FNZsecure-App frei. Der Abruf im Browser-Fenster übernimmt die Konten wie bisher.")
                        .appFont(.caption).foregroundStyle(Theme.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                    Button {
                        saveLoginIfChanged()
                        if !inSyncRunWindow { dismiss() }
                        model.pendingLogin = nil
                        model.webLoginConnection = currentConnection
                    } label: {
                        Label("Im Browser-Fenster anmelden …", systemImage: "safari")
                    }
                }
            }
            SyncPromptButtons(cancel: model.cancelPendingLogin) {
                Button(action: start) {
                    Text("Abrufen").frame(maxWidth: .infinity)
                }
                .keyboardShortcut(.defaultAction)
                .buttonStyle(.borderedProminent)
                .disabled(secret.isEmpty || login.trimmingCharacters(in: .whitespaces).isEmpty)
            }
        }
        .padding(24)
        .macFrame(minWidth: 420)
        .onAppear {
            login = connection.loginName
            savePin = model.connectionStatus(connection.id)?.hasPin ?? false
        }
    }

    private var currentConnection: BankConnection {
        model.connections.first { $0.id == connection.id } ?? connection
    }

    private func saveLoginIfChanged() {
        let l = isTR ? normalizePhoneNumber(input: login) : login.trimmingCharacters(in: .whitespaces)
        if l != connection.loginName {
            model.updateConnection(connection.id, name: connection.displayName, login: l)
        }
    }

    private func start() {
        guard !secret.isEmpty else { return }
        saveLoginIfChanged()
        let s = secret
        secret = ""
        model.setConnectionPin(connection.id, savePin ? s : nil)
        model.startSync(currentConnection, secret: s)
    }
}

// MARK: - Edit sheet for a connected bank

/// The TAN method in a login's edit sheet (#2047): the draft and what is stored ("" = automatic).
struct TanChoiceDraft: Equatable {
    var value: String
    private(set) var stored: String

    init(_ stored: String = "") {
        value = stored
        self.stored = stored
    }

    var changed: Bool { value != stored }

    /// Writes a changed draft with `write`; it only counts as stored when `write` succeeded,
    /// so a failed save keeps it changed for the next try.
    mutating func save(_ write: (String) -> Bool) -> Bool {
        guard changed else { return true }
        guard write(value) else { return false }
        stored = value
        return true
    }
}

/// Shows and edits everything stored for one bank login.
struct ConnectionEditSheet: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    let connection: BankConnection

    @State private var name = ""
    @State private var login = ""
    @State private var pin = ""
    @State private var advanziaSettings = AdvanziaConnectionSettingsState()
    @State private var storePin = false
    @State private var tanMedium = ""
    @State private var customerID = ""
    @State private var initialCustomerID = ""
    private var customerIDKey: String { "fints.customer_id.\(connection.id)" }
    private var isFinTs: Bool { [.volksbankKasselGoettingen, .direkt1822, .finTsGeneric].contains(connection.connector) }
    private var tanMediumKey: String { "fints.tan_medium.\(connection.id)" }
    /// TAN method chosen for this login, "" = automatic (#2047), and the bank's methods to choose from.
    @State private var tanChoice = TanChoiceDraft()
    @State private var tanFunctions: [FinTsTanFunction] = []
    /// Application-ID / key: shown and saved for this login only (#824).
    private static let ebIDKey = "enablebanking.application_id"
    private static let ebPemKey = "enablebanking.private_key_pem"
    private func isEBAppKey(_ key: String) -> Bool { key == Self.ebIDKey || key == Self.ebPemKey }
    /// PayPal REST app / API signature: shown and saved for this login only (#1846).
    private func isPayPalKey(_ key: String) -> Bool {
        connection.connector == .payPal && AppModel.payPalCredentialKeys.contains(key)
    }
    @State private var values: [String: String] = [:]
    /// Enable Banking application of this login as loaded (#824): saved per login, only when changed.
    @State private var loadedEBApp: (id: String, pem: String) = ("", "")
    @State private var revealed: Set<String> = []
    @State private var importingKey = false
    @State private var status: ConnectionStatus?
    @State private var confirmRemove: BankConnection?
    @State private var selection = AccountSelectionDraft()
    /// Document retrieval of this connection (only for banks that deliver documents).
    @State private var documentsSupported = false
    @State private var confirmResort = false
    @State private var resorting = false
    @State private var confirmRebuild = false
    @State private var documentsFetch = true
    /// "Dokumente abrufen" is off: nothing that fetches documents runs (Postbox included).
    private var documentsBlocked: Bool { documentsSupported && !documentsFetch }
    @State private var initialDocumentsFetch = true
    /// Full fetch at the next sync (#1043): `max`, days, or "" for none.
    @State private var fullHistory = ""
    @State private var initialFullHistory = ""
    /// Sharinbox: "Nicht zugeteilte Aktienrechte abrufen".
    @State private var rightsFetch = true
    @State private var initialRightsFetch = true
    @State private var syncSchedule = 0
    @State private var initialSyncSchedule = 0
    /// Browser-login connections: join "Alle Konten abrufen" with their sign-in window.
    @State private var portalInSyncAll = false
    @State private var initialPortalInSyncAll = false
    /// Logins without a sign-in window: join "Alle Konten abrufen" (on unless switched off).
    @State private var inSyncAll = true
    @State private var initialInSyncAll = true
    /// The values as loaded: "Speichern" is only available once something differs.
    @State private var initialValues: [String: String] = [:]
    @State private var initialTanMedium = ""
    @State private var confirmClear: SessionClear?
    @State private var capabilitiesCopied = false
    @State private var capabilitiesCopiedTask: Task<Void, Never>?

    /// Session data whose deletion is being confirmed.
    private enum SessionClear: Identifiable {
        case portal, tradeRepublic
        var id: Self { self }
    }

    private var isRah10: Bool { model.usesRah10(connection) }

    private var descriptor: BankDescriptor? { bankCatalog().first { $0.kind == connection.connector } }

    /// Global setting keys relevant for this connector.
    private var keys: [String] {
        let all = allKeys
        // With GiroCrab's own registration built in, it is chosen in Settings, not per bank.
        return model.fintsBuiltinAvailable ? all.filter { $0 != "fints.product_id" } : all
    }

    private var allKeys: [String] {
        switch connection.connector {
        case .volksbankKasselGoettingen: return ["fints.url.52090000", "fints.product_id", "fints.product_version"]
        case .direkt1822: return ["fints.url.50050201", "fints.product_id", "fints.product_version"]
        case .finTsGeneric: return isRah10 ? ["fints.product_id", "fints.product_version"] : ["fints.url.\(connection.bankCode)", "fints.product_id", "fints.product_version"]
        case .comdirect: return ["comdirect.client_id", "comdirect.client_secret"]
        case .kontist: return ["kontist.client_id", "kontist.client_secret"]
        case .bitcoin: return ["bitcoin.esplora_url"]
        case .ethereum: return ["ethereum.rpc_url"]
        case .payPal: return ["paypal.client_id", "paypal.client_secret", "paypal.environment"]
        case .tradeRepublic: return []
        case .americanExpress, .amazonVisa, .advanzia, .edenred: return []
        case .bunq: return ["bunq.environment"]
        case .bitcoinCore: return ["bitcoin_core.datadir", "bitcoin_core.rpc_url"]
        case .enableBanking: return ["enablebanking.application_id", "enablebanking.private_key_pem", "enablebanking.redirect_url"]
        case .scalableCapital, .trading212, .amazonOrders, .fnz, .ibkr, .dab, .quirion, .sharinbox, .axaShareplan, .unionInvestment, .airPlus, .commerzbankCards, .berghausCie, .raisin, .easybank, .alteLeipziger, .volkswagenBank, .uberspace, .schwaebischHall, .equatePlus, .ffb, .fordMoney, .opelDirektbank, .hanseaticBank, .bhw, .finpension, .monefit, .goAndGrow, .ayvensBank, .bwBankCard, .lbsSued, .bitpanda: return []
        }
    }

    /// comdirect via FinTS: the API credentials for the Postbox (#838), shown in its section.
    private var postboxKeys: [String] {
        isComdirect && connection.connector == .finTsGeneric ? ["comdirect.client_id", "comdirect.client_secret"] : []
    }

    /// Optional power-user PSD2 credentials (collapsed "Erweitert" section).
    private var advancedKeys: [String] {
        switch connection.connector {
        case .americanExpress: return ["enablebanking.use.amex", "enablebanking.application_id", "enablebanking.private_key_pem", "enablebanking.redirect_url", "enablebanking.aspsp.amex", "enablebanking.country.amex"]
        // Prototype #156: classic NVP API instead of the REST app.
        case .payPal: return AppModel.payPalSignatureKeys
        case .amazonVisa: return ["enablebanking.use.amazonvisa", "enablebanking.application_id", "enablebanking.private_key_pem", "enablebanking.redirect_url", "enablebanking.aspsp.amazonvisa", "enablebanking.country.amazonvisa"]
        default: return []
        }
    }
    /// PSD2 consent: end date, warning before expiry, accounts without
    /// access, and "Neu verbinden …" (new consent at the bank).
    @ViewBuilder private func consentRows(_ st: ConnectionStatus) -> some View {
        let end = PSD2Consent.parse(st.consentValidUntil)
        let stage = PSD2Consent.stage(until: end)
        LabeledContent("Zustimmung") {
            if let end {
                HStack(spacing: 6) {
                    Text("gültig bis \(end.formatted(date: .abbreviated, time: .omitted))")
                    switch stage {
                    case .expired:
                        Label("abgelaufen", systemImage: "exclamationmark.triangle.fill")
                            .foregroundStyle(Theme.negative)
                    case .expiringSoon:
                        Label("noch \(max(0, PSD2Consent.daysLeft(until: end))) Tage", systemImage: "clock.badge.exclamationmark")
                            .foregroundStyle(Theme.warning)
                    default:
                        EmptyView()
                    }
                }
                .appFont(.callout)
            } else {
                Text("keine Zustimmung gespeichert").foregroundStyle(Theme.secondary)
            }
        }
        if st.revokedAccountCount > 0 {
            LabeledContent("Ohne Zugriff") {
                Label("\(st.revokedAccountCount) Konten", systemImage: "lock.slash")
                    .foregroundStyle(Theme.warning)
                    .help("Diese Konten sind in der Zustimmung nicht mehr enthalten. Buchungen bleiben erhalten; Konto bei Bedarf selbst löschen.")
            }
        }
        Button {
            guard save() else { return }
            dismiss()
            model.reconnect(connection)
        } label: { Label("Neu verbinden …", systemImage: "arrow.triangle.2.circlepath") }
            .help("Neue Zustimmung bei der Bank erteilen (z. B. vor Ablauf oder um Konten hinzuzufügen oder zu entfernen).")
        Text("Konten in Enable Banking verknüpft oder entfernt? Das wirkt erst nach „Neu verbinden“.")
            .appFont(.caption).foregroundStyle(Theme.secondary)
    }

    private var isPortal: Bool { connection.connector == .americanExpress || connection.connector == .amazonVisa }
    @State private var importingStatement = false
    @State private var importingFinpension = false
    @State private var confirmSwitch = false
    /// comdirect via FinTS: Postbox through the bank's API as well (#838).
    @State private var postbox = false
    @State private var c24All = false
    /// comdirect logins can switch between FinTS and comdirect's own API.
    /// Consorsbank via FinTS: documents from the Online-Archiv as well (#1024).
    private var isConsorsbankFinTS: Bool {
        connection.connector == .finTsGeneric && connection.bankCode == "76030080"
    }
    /// ING via FinTS: documents from the Post-Box of the online banking as well (#1465).
    private var isIngFinTS: Bool {
        connection.connector == .finTsGeneric && connection.bankCode == "50010517"
    }
    /// C24 through Enable Banking: statements from the web banking.
    private var isC24: Bool { model.connectionKey(connection) == "enablebanking:DE:C24" }
    /// DKB via FinTS: depot activities are read from the stored statements (#2250).
    private var isDkbFinTS: Bool {
        connection.connector == .finTsGeneric && connection.bankCode == "12030000"
    }
    private var isComdirect: Bool {
        connection.connector == .comdirect
            || (connection.connector == .finTsGeneric && ["20041111", "20041133", "20041144", "20041155"].contains(connection.bankCode))
    }
    @State private var showAdvanced = false

    private var usesPin: Bool { [.volksbankKasselGoettingen, .direkt1822, .finTsGeneric, .comdirect, .tradeRepublic, .trading212, .bunq, .ibkr, .easybank, .alteLeipziger, .volkswagenBank, .uberspace, .ffb, .fordMoney, .opelDirektbank, .hanseaticBank, .bhw, .kontist, .monefit, .finpension, .goAndGrow, .ayvensBank, .fnz, .bwBankCard, .lbsSued, .bitpanda].contains(connection.connector) }
    /// Logins whose stored secret is a password, not a PIN.
    private var usesPassword: Bool { [.easybank, .alteLeipziger, .uberspace, .fordMoney, .opelDirektbank, .hanseaticBank, .kontist, .monefit, .finpension, .goAndGrow, .ayvensBank].contains(connection.connector) }
    private var isTR: Bool { connection.connector == .tradeRepublic }
    /// Amex, Amazon Visa, Schwäbisch Hall, AirPlus and Commerzbank cards: portal credentials are
    /// kept as vault secrets and filled into the login form of the portal window.
    private var savesPortalLogin: Bool { AppModel.supportsStoredPortalLogin(connection.connector) }
    @State private var storePortalLogin = false
    @State private var portalUser = ""
    @State private var initialPortalUser = ""
    @State private var initialStorePortalLogin = false

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 10) {
                SymbolTile(symbol: connection.sfSymbol, tint: connection.tint, size: 34)
                VStack(alignment: .leading, spacing: 2) {
                    Text(connection.displayName).appFont(.headline).sensitive()
                    Text(descriptor?.protocol ?? "").appFont(.caption).foregroundStyle(Theme.secondary)
                }
                Spacer()
            }
            .padding(20)
            Divider()
            Form {
                Section {
                    TextField("Anzeigename", text: $name)
                    // why a new name may not show in the sidebar (#1467)
                    switch model.accountsWithOwnBankLabel(connectionID: connection.id) {
                    case 0: EmptyView()
                    case 1:
                        Text("Ein Konto dieses Zugangs zeigt in der Seitenleiste einen eigenen Banknamen oder keinen (Kontoeinstellungen).")
                            .appFont(.caption).foregroundStyle(Theme.secondary)
                    case let n:
                        Text("\(n) Konten dieses Zugangs zeigen in der Seitenleiste einen eigenen Banknamen oder keinen (Kontoeinstellungen).")
                            .appFont(.caption).foregroundStyle(Theme.secondary)
                    }
                    TextField(descriptor?.loginLabel ?? String(localized: "Benutzerkennung"), text: $login)
                        .disabled(isRah10)
                        .autocorrectionDisabled()
                        .sensitive() // login names and card numbers
                    if isTR && !login.isEmpty {
                        LabeledContent("Gespeichert als") { Text(normalizePhoneNumber(input: login)).sensitive() }
                    }
                    let blz = connection.bankCode.isEmpty ? (descriptor?.bankCode ?? "") : connection.bankCode
                    if !blz.isEmpty, isFinTs {
                        LabeledContent("BLZ", value: blz)
                    }
                    if usesPin {
                        Toggle(isRah10 ? "Passwort im Tresor speichern" : [.bunq, .bitpanda].contains(connection.connector) ? "API-Schlüssel im Tresor speichern" : connection.connector == .ibkr ? "Flex-Query-ID im Tresor speichern" : connection.connector == .bhw ? "Anmeldedaten im Tresor speichern" : connection.connector == .trading212 ? "API-Secret im Tresor speichern" : usesPassword ? "Passwort im Tresor speichern" : "PIN im Tresor speichern", isOn: $storePin)
                        if storePin {
                            SecureField(isRah10 ? "Passwort der Schlüsseldatei (leer = unverändert)" : connection.connector == .trading212 ? "API-Secret" : status?.hasPin == true ? "Gespeicherte PIN (leer = unverändert)" : (connection.connector == .ibkr ? "Flex-Query-ID" : connection.connector == .bitpanda ? "API-Schlüssel" : connection.connector == .bhw ? "Vorname;TT.MM.JJJJ;PLZ" : usesPassword ? "Passwort" : "PIN"), text: $pin)
                        }
                    }
                    if isFinTs {
                        // Name of the TAN device some banks require in every TAN request
                        // (Deutsche Bank / Postbank BestSign, error 9210).
                        TextField("TAN-Medium", text: $tanMedium, prompt: Text("Optional"))
                            .autocorrectionDisabled()
                    }
                    // A key file brings its own customer ID.
                    if isFinTs, !isRah10 {
                        TextField("Kunden-ID", text: $customerID, prompt: Text("Optional"))
                            .autocorrectionDisabled()
                            .sensitive()
                    }
                    // The bank's methods are known after the first sync (#2047); a key file login has no TAN.
                    if isFinTs, !isRah10 {
                        Picker("TAN-Verfahren", selection: $tanChoice.value) {
                            Text("Automatisch").tag("")
                            ForEach(tanFunctions, id: \.code) { Text($0.name).tag($0.code) }
                        }
                        .disabled(tanFunctions.isEmpty)
                        .help("Automatisch: GiroCrab wählt das Verfahren. Ein gewähltes Verfahren gilt, solange die Bank es anbietet.")
                        if tanFunctions.isEmpty {
                            Group {
                                if connection.lastSyncUnix == nil {
                                    Text("Nach dem ersten Abruf wählbar.")
                                } else {
                                    Text("Keine wählbaren Verfahren bekannt. Der nächste Abruf aktualisiert die Liste.")
                                }
                            }
                            .appFont(.caption).foregroundStyle(Theme.secondary)
                        }
                    }
                    if documentsSupported {
                        Toggle("Dokumente abrufen", isOn: $documentsFetch)
                            .help(isFinTs
                                ? Text("Aus: keine neuen Dokumente, bereits gespeicherte bleiben.")
                                : Text("Belege, Kontoauszüge und Postbox-Dokumente werden bei jedem Abruf geladen. Aus: keine neuen Dokumente, bereits gespeicherte bleiben. Beim Einschalten lädt der nächste Abruf fehlende Dokumente nach."))
                        // FinTS brings PDF statements only, per account (#1465)
                        if isFinTs {
                            Text("Per FinTS kommen nur PDF-Kontoauszüge, und nur wenn die Bank sie per FinTS anbietet: beim Sync für Konten, bei denen unter „Dokumente“ „Kontoauszüge automatisch beim Sync abrufen“ eingeschaltet ist, sonst über „Kontoauszüge abrufen“ an gleicher Stelle. Postbox-Dokumente wie Wertpapier- oder Ertragsabrechnungen ruft GiroCrab per FinTS nicht ab.")
                                .appFont(.caption).foregroundStyle(Theme.secondary)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                    }
                    if connection.connector == .sharinbox {
                        Toggle("Nicht zugeteilte Aktienrechte abrufen", isOn: $rightsFetch)
                            .help("Aktienrechte, die erst später zugeteilt werden, erscheinen als eigene Position im Depot. Aus: die Position wird entfernt und nicht mehr abgerufen.")
                    }
                } header: { Text("Zugang").appSectionHeader() }
                if connection.connector == .advanzia {
                    AdvanziaConnectionFields(state: advanziaSettings)
                }
                if !keys.isEmpty {
                    Section {
                        ForEach(keys, id: \.self) { key in field(key) }
                    } header: { Text(sectionTitle).appSectionHeader() }
                }
                // Prototype #156: classic NVP API (API signature) instead of the REST app.
                if connection.connector == .payPal {
                    Section {
                        DisclosureGroup("Erweitert: API-Signatur (klassische NVP-API)", isExpanded: $showAdvanced) {
                            Text("Ist die API-Signatur gesetzt, ruft GiroCrab per API-Benutzername, API-Passwort und Signatur ab; Client-ID und Secret werden dann nicht gebraucht.")
                                .appFont(.caption).foregroundStyle(Theme.secondary)
                                .fixedSize(horizontal: false, vertical: true)
                            ForEach(advancedKeys, id: \.self) { key in field(key) }
                        }
                    }
                }
                if connection.connector == .finpension {
                    Section {
                        Text("Optional können Sie hier auch eine CSV- oder JSON-Exportdatei (Transaktionsbericht oder Depotaufstellung) aus Ihrem Finpension-Konto manuell importieren.")
                            .appFont(.caption).foregroundStyle(Theme.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                        Button { importingFinpension = true } label: { Label("Finpension-Export importieren …", systemImage: "doc.badge.plus") }
                            .buttonStyle(.bordered)
                            .fileImporter(isPresented: $importingFinpension, allowedContentTypes: [.commaSeparatedText, .json, .plainText, .data]) { result in
                                if case .success(let url) = result {
                                    guard save() else { return }
                                    model.importFinpension(connection, url: url)
                                    dismiss()
                                }
                            }
                    }
                }
                if isPortal {
                    Section {
                        Text(connection.connector == .amazonVisa
                             ? "Melden Sie sich im Browser-Fenster mit Ihrer E-Mail, Ihrem Zugangscode und 2FA an. GiroCrab liest die Umsätze direkt aus dem Portal – es sind keine API-Schlüssel nötig. Die Sitzung bleibt für spätere Abrufe erhalten."
                             : "Melden Sie sich im Browser-Fenster mit Ihrem normalen Benutzernamen, Passwort und 2FA an. GiroCrab liest die Umsätze direkt aus dem Portal – es sind keine API-Schlüssel nötig. Die Sitzung bleibt für spätere Abrufe erhalten.")
                            .appFont(.caption).foregroundStyle(Theme.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                        Button {
                            guard save() else { return }
                            dismiss()
                            model.webLoginConnection = model.connections.first { $0.id == connection.id } ?? connection
                        } label: { Label("Anmelden & Abrufen", systemImage: "safari") }
                            .buttonStyle(.borderedProminent)
                        Button { importingStatement = true } label: { Label("CSV- oder PDF-Kontoauszug importieren …", systemImage: "doc.badge.plus") }
                            .fileImporter(isPresented: $importingStatement, allowedContentTypes: [.commaSeparatedText, .plainText, .pdf, .data]) { result in
                                if case .success(let url) = result {
                                    guard save() else { return }
                                    model.importStatement(connection, url: url)
                                    dismiss()
                                }
                            }
                        if savesPortalLogin {
                            Toggle("Anmeldedaten im Tresor speichern", isOn: $storePortalLogin)
                            if storePortalLogin {
                                if connection.connector == .americanExpress || connection.connector == .amazonVisa {
                                    TextField(connection.connector == .amazonVisa ? "E-Mail" : "Benutzername", text: $portalUser)
                                        .autocorrectionDisabled()
                                        .textContentType(.username)
                                        .sensitive()
                                }
                                if connection.connector == .amazonVisa {
                                    SecureField(status?.hasPin == true ? "Gespeicherter Zugangscode (leer = unverändert)" : "Zugangscode", text: $pin)
                                        .textContentType(.password)
                                        .sensitive()
                                } else {
                                    SecureField(status?.hasPin == true ? "Gespeichertes Passwort (leer = unverändert)" : "Passwort", text: $pin)
                                        .textContentType(.password)
                                }
                                Text("GiroCrab trägt beide verschlüsselt gespeichert ins Anmeldeformular ein. „Anmelden“ und den Bestätigungscode bestätigen Sie selbst.")
                                    .appFont(.caption).foregroundStyle(Theme.secondary)
                                    .fixedSize(horizontal: false, vertical: true)
                            }
                        }
                        Button("Web-Sitzung (Cookies) löschen …", role: .destructive) { confirmClear = .portal }
                    } header: { Text("Direkt-Login (Web-Session)").appSectionHeader() }
                    Section {
                        DisclosureGroup("Erweitert: Eigene PSD2/Enable-Banking API (Optional)", isExpanded: $showAdvanced) {
                            Text("Nur für Power-User: Mit eigener Application-ID und PEM-Schlüssel nutzt GiroCrab statt des Web-Logins die PSD2-Schnittstelle von Enable Banking.")
                                .appFont(.caption).foregroundStyle(Theme.secondary)
                            ForEach(advancedKeys, id: \.self) { key in field(key) }
                        }
                    }
                }
                // Browser-only portals keep their session cookies in the app's web
                // store: offer to remove them like for the card portals above. For
                // Edenred this revokes the remembered sign-in (SSO on edenred.io too).
                if [.schwaebischHall, .edenred, .airPlus, .commerzbankCards].contains(connection.connector) {
                    Section {
                        Button {
                            guard save() else { return }
                            dismiss()
                            model.webLoginConnection = model.connections.first { $0.id == connection.id } ?? connection
                        } label: { Label("Anmelden & Abrufen", systemImage: "safari") }
                            .buttonStyle(.borderedProminent)
                        if savesPortalLogin {
                            Toggle("Anmeldedaten im Tresor speichern", isOn: $storePortalLogin)
                            if storePortalLogin {
                                TextField(connection.connector == .airPlus ? "E-Mail" : "Benutzername", text: $portalUser)
                                    .autocorrectionDisabled()
                                    .textContentType(.username)
                                    .sensitive()
                                SecureField(status?.hasPin == true ? "Gespeichertes Passwort (leer = unverändert)" : "Passwort", text: $pin)
                                    .textContentType(.password)
                                Text("GiroCrab trägt beide verschlüsselt gespeichert ins Anmeldeformular ein. „Anmelden“ und den Bestätigungscode bestätigen Sie selbst.")
                                    .appFont(.caption).foregroundStyle(Theme.secondary)
                                    .fixedSize(horizontal: false, vertical: true)
                            }
                        }
                        if connection.connector != .airPlus {
                            Button("Web-Sitzung (Cookies) löschen …", role: .destructive) { confirmClear = .portal }
                        }
                    } header: { Text("Direkt-Login (Web-Session)").appSectionHeader() }
                }
                if isComdirect {
                    Section {
                        LabeledContent("Abrufweg", value: connection.connector == .comdirect
                            ? String(localized: "Schnittstelle der Bank") : String(localized: "Online-Banking (FinTS)"))
                        Button(connection.connector == .comdirect ? "Auf FinTS umstellen …" : "Auf die Schnittstelle der Bank umstellen …") {
                            confirmSwitch = true
                        }
                        .disabled(model.syncingConnectionID != nil)
                    } header: {
                        Text("Abrufweg").appSectionHeader()
                    } footer: {
                        Text("Konten, Kategorien und Notizen bleiben erhalten. Beim nächsten Abruf ordnet GiroCrab Konten und Buchungen dem neuen Weg zu.")
                            .appFont(.caption).foregroundStyle(Theme.secondary)
                            .leadingFooter()
                    }
                    if connection.connector == .finTsGeneric {
                        Section {
                            ForEach(postboxKeys, id: \.self) { key in field(key) }
                            Toggle("Postbox über die Schnittstelle der Bank abrufen", isOn: Binding(
                                get: { postbox },
                                set: { on in
                                    // the switch needs the credentials stored
                                    if on { saveSettings(postboxKeys) }
                                    model.setComdirectPostbox(connection.id, on)
                                    postbox = model.comdirectPostboxEnabled(connection.id)
                                }))
                                .disabled(documentsBlocked)
                            if documentsBlocked {
                                Label("Wird nicht abgerufen, solange „Dokumente abrufen“ oben ausgeschaltet ist.", systemImage: "info.circle")
                                    .appFont(.caption).foregroundStyle(Theme.secondary)
                            }
                            if postbox {
                                Button {
                                    guard save() else { return }
                                    dismiss()
                                    model.fetchComdirectPostbox(model.connections.first { $0.id == connection.id } ?? connection)
                                } label: { Label("Postbox jetzt abrufen", systemImage: "tray.and.arrow.down") }
                                    .disabled(model.syncingConnectionID != nil || documentsBlocked)
                            }
                        } header: {
                            Text("Postbox").appSectionHeader()
                        } footer: {
                            Text("Kontoauszüge, Finanzreport und Wertpapierabrechnungen aus der comdirect-Postbox, höchstens einmal pro Woche beim Abruf. Dafür sind Client-ID und Client-Secret der comdirect-API nötig und eine eigene Freigabe in der photoTAN-App. Wertpapierdokumente kommen ans Depot, die übrigen auf das erste Girokonto. Über das Kontextmenü in „Belege & Postbox“ lässt sich ein Dokument einem anderen Konto zuordnen.")
                                .appFont(.caption).foregroundStyle(Theme.secondary)
                                .leadingFooter()
                        }
                    }
                }
                if isConsorsbankFinTS {
                    Section {
                        Toggle("Online-Archiv abrufen", isOn: Binding(
                            get: { postbox },
                            set: { on in
                                model.setComdirectPostbox(connection.id, on)
                                postbox = model.comdirectPostboxEnabled(connection.id)
                            }))
                            .disabled(documentsBlocked)
                        if documentsBlocked {
                            Label("Wird nicht abgerufen, solange „Dokumente abrufen“ oben ausgeschaltet ist.", systemImage: "info.circle")
                                .appFont(.caption).foregroundStyle(Theme.secondary)
                        }
                        if postbox {
                            Button {
                                guard save() else { return }
                                dismiss()
                                model.fetchComdirectPostbox(model.connections.first { $0.id == connection.id } ?? connection)
                            } label: { Label("Online-Archiv jetzt abrufen", systemImage: "tray.and.arrow.down") }
                                .disabled(model.syncingConnectionID != nil || documentsBlocked)
                        }
                    } header: {
                        Text("Online-Archiv").appSectionHeader()
                    } footer: {
                        Text("Kontoauszüge, Abrechnungen, Depotauszüge und Steuerdokumente aus dem Online-Archiv der Consorsbank, höchstens einmal pro Woche beim Abruf. GiroCrab meldet sich dafür mit Kontonummer und PIN dieses Zugangs im Online-Banking an, die Anmeldung geben Sie in der Consorsbank App frei. Die Schnittstelle ist inoffiziell. Gespeicherte Dokumente werden nicht erneut geladen, denn jeder Abruf markiert ein Dokument bei der Bank als gelesen.")
                            .appFont(.caption).foregroundStyle(Theme.secondary)
                            .leadingFooter()
                    }
                }
                if isC24 {
                    Section {
                        Toggle("Kontoauszüge abrufen", isOn: Binding(
                            get: { postbox },
                            set: { on in
                                model.setComdirectPostbox(connection.id, on)
                                postbox = model.comdirectPostboxEnabled(connection.id)
                            }))
                            .disabled(documentsBlocked)
                        if documentsBlocked {
                            Label("Wird nicht abgerufen, solange „Dokumente abrufen“ oben ausgeschaltet ist.", systemImage: "info.circle")
                                .appFont(.caption).foregroundStyle(Theme.secondary)
                        }
                        if postbox {
                            Toggle("Auch andere C24-Konten abrufen", isOn: Binding(
                                get: { c24All },
                                set: { on in
                                    model.setC24AllAccounts(connection.id, on)
                                    c24All = model.c24AllAccounts(connection.id)
                                }))
                                .disabled(documentsBlocked)
                            Button {
                                guard save() else { return }
                                // a changed account selection first, as for the normal fetch
                                let id = connection.id
                                let draft = selection
                                // the sheet stays open until it is saved: a failed save keeps the edits
                                Task { @MainActor in
                                    if await draft.saveIfChanged(model: model, connectionId: id) {
                                        dismiss()
                                        model.fetchComdirectPostbox(model.connections.first { $0.id == id } ?? connection)
                                    } else if let message = draft.error {
                                        model.showError(String(localized: "Kontenauswahl nicht gespeichert"), message)
                                    }
                                }
                            } label: { Label("Jetzt abrufen", systemImage: "tray.and.arrow.down") }
                                .disabled(model.syncingConnectionID != nil || documentsBlocked || selection.saving)
                        }
                    } footer: {
                        Text("Kontoauszüge aus dem C24 Web-Banking für die hier aktiven Konten und ihre Pockets, höchstens einmal pro Woche beim Abruf. Sie scannen dafür einen QR-Code mit der C24-App und geben Ihre Web-PIN ein. Die PIN wird nicht gespeichert. Die Schnittstelle ist inoffiziell.")
                            .appFont(.caption).foregroundStyle(Theme.secondary)
                            .leadingFooter()
                    }
                }
                if isIngFinTS {
                    Section {
                        Toggle("Post-Box abrufen", isOn: Binding(
                            get: { postbox },
                            set: { on in
                                model.setComdirectPostbox(connection.id, on)
                                postbox = model.comdirectPostboxEnabled(connection.id)
                            }))
                            .disabled(documentsBlocked)
                        if documentsBlocked {
                            Label("Wird nicht abgerufen, solange „Dokumente abrufen“ oben ausgeschaltet ist.", systemImage: "info.circle")
                                .appFont(.caption).foregroundStyle(Theme.secondary)
                        }
                        if postbox {
                            Button {
                                guard save() else { return }
                                // a changed account selection first, as for the normal fetch
                                let id = connection.id
                                let draft = selection
                                // the sheet stays open until it is saved: a failed save keeps the edits
                                Task { @MainActor in
                                    if await draft.saveIfChanged(model: model, connectionId: id) {
                                        dismiss()
                                        model.fetchComdirectPostbox(model.connections.first { $0.id == id } ?? connection)
                                    } else if let message = draft.error {
                                        model.showError(String(localized: "Kontenauswahl nicht gespeichert"), message)
                                    }
                                }
                            } label: { Label("Post-Box jetzt abrufen", systemImage: "tray.and.arrow.down") }
                                .disabled(model.syncingConnectionID != nil || documentsBlocked || selection.saving)
                        }
                    } header: {
                        Text("Post-Box").appSectionHeader()
                    } footer: {
                        Text("Kontoauszüge, Abrechnungen und Steuerdokumente aus der Post-Box der ING, höchstens einmal pro Woche beim Abruf. Die ING bietet sie nicht per FinTS an. GiroCrab meldet sich dafür mit Zugangsnummer und PIN dieses Zugangs im Online-Banking an, die Anmeldung bestätigen Sie in der ING App. Die Schnittstelle ist inoffiziell. Gespeicherte Dokumente werden nicht erneut geladen, denn jeder Abruf markiert ein Dokument bei der Bank als gelesen.")
                            .appFont(.caption).foregroundStyle(Theme.secondary)
                            .leadingFooter()
                    }
                }
                if model.supportsSyncSchedule(connection) {
                    Section {
                        Picker("Abrufintervall", selection: $syncSchedule) {
                            ForEach(AutoSync.scheduleOptions, id: \.self) { hours in
                                Text(AutoSync.label(hours)).tag(hours)
                            }
                            if !AutoSync.scheduleOptions.contains(syncSchedule) {
                                Text(AutoSync.label(syncSchedule)).tag(syncSchedule)
                            }
                        }
                        if syncSchedule != AutoSync.never, model.offersSyncAllExclusion(connection) {
                            Toggle("Bei „Alle Konten abrufen“ einbeziehen", isOn: $inSyncAll)
                        }
                        if let hint = model.autoSyncHint(connection) {
                            Text(hint)
                                .appFont(.caption).foregroundStyle(Theme.secondary)
                                .leadingFooter()
                        }
                    } header: { Text("Abruf").appSectionHeader() }
                }
                if model.offersSyncAllPortal(connection) {
                    Section {
                        Toggle("Bei „Alle Konten abrufen“ einbeziehen", isOn: $portalInSyncAll)
                    } header: {
                        Text("Abruf").appSectionHeader()
                    } footer: {
                        Text(connection.connector == .fnz
                             ? "Startet denselben Abruf wie bei einer einzelnen Aktualisierung. PIN-Eingabe und ein gegebenenfalls nötiger Browser-Fallback laufen im normalen FNZ-Ablauf."
                             : "Öffnet das Anmeldefenster dieses Zugangs, nachdem die Bankzugänge ohne Anmeldefenster abgerufen sind. Nach „Fertig“ geht es mit dem nächsten weiter, „Abbrechen“ lässt diesen Zugang aus.")
                            .appFont(.caption).foregroundStyle(Theme.secondary)
                            .leadingFooter()
                    }
                }
                // the portal window always asks for the longest range the bank answers
                if connection.connector != .commerzbankCards {
                    Section {
                        Picker("Beim nächsten Abruf", selection: $fullHistory) {
                            Text("Ab dem neuesten Umsatz").tag("")
                            ForEach(HistoryRange.pickerOptions, id: \.setting) { Text($0.title).tag($0.setting) }
                            if !fullHistory.isEmpty, !HistoryRange.pickerOptions.contains(where: { $0.setting == fullHistory }) {
                                Text("\(Int(fullHistory) ?? 90) Tage").tag(fullHistory)
                            }
                        }
                    } header: {
                        Text("Umsätze").appSectionHeader()
                    } footer: {
                        Text("Ein Zeitraum holt beim nächsten Abruf alle Umsätze daraus, auch für Konten, die schon Umsätze haben. Vorhandene Umsätze werden nicht doppelt angelegt. Für mehr als 90 Tage verlangen viele Banken eine TAN.")
                            .appFont(.caption).foregroundStyle(Theme.secondary)
                            .leadingFooter()
                    }
                }
                Section {
                    // saved by the sheet's own Speichern, so there is a single place to confirm
                    AccountSelectionList(connection: connection, showsSaveButton: false, draft: selection)
                } header: { Text("Kontenauswahl").appSectionHeader() }
                Section {
                    if let st = status {
                        LabeledContent("Konten", value: "\(st.accountCount)")
                        LabeledContent("Buchungen", value: "\(st.bookingCount)")
                        if connection.connector == .enableBanking {
                            consentRows(st)
                        }
                        if isTR {
                            LabeledContent("Sitzung", value: st.hasSession ? sessionText(st) : "keine gespeichert")
                            if st.hasSession {
                                Button("Sitzung löschen …", role: .destructive) { confirmClear = .tradeRepublic }
                            }
                            Button("Historie neu aufbauen …") { confirmRebuild = true }
                                .disabled(model.syncingConnectionID != nil)
                        }
                    }
                    if let t = connection.lastSyncUnix {
                        LabeledContent("Letzter Abruf") { Text(Date(timeIntervalSince1970: TimeInterval(t)), style: .relative) }
                    }
                    if isTR || isComdirect || isDkbFinTS || [.fnz, .quirion].contains(connection.connector) {
                        Button("Dokumente neu einsortieren …") { confirmResort = true }
                            .disabled(resorting || model.syncingConnectionID != nil)
                    }
                    if isTR {
                        Button {
                            guard save() else { return }
                            dismiss()
                            model.webLoginConnection = model.connections.first { $0.id == connection.id } ?? connection
                        } label: { Label("Im Browser-Fenster anmelden …", systemImage: "safari") }
                    }
                    Button {
                        if let report = model.exportConnectionCapabilities(connection.id) {
                            copyToPasteboard(report)
                            capabilitiesCopied = true
                            capabilitiesCopiedTask?.cancel()
                            capabilitiesCopiedTask = Task {
                                try? await Task.sleep(for: .seconds(2))
                                if !Task.isCancelled {
                                    capabilitiesCopied = false
                                }
                            }
                        }
                    } label: {
                        Label(
                            capabilitiesCopied ? "Bank-Fähigkeiten kopiert" : "Bank-Fähigkeiten kopieren",
                            systemImage: capabilitiesCopied ? "checkmark" : "doc.on.doc"
                        )
                    }
                    .disabled(!model.exportAllowed)
                    .help("Kopiert unterstützte Bank-Funktionen (ohne Zugangsdaten/IBANs; vor dem Teilen kurz prüfen).")
                } header: { Text("Status").appSectionHeader() }
            }
            .formStyle(.grouped)
            Divider()
            ViewThatFits(in: .horizontal) {
                // HIG: the default button (Return) is the rightmost one.
                HStack { removeBtn; Spacer(); cancelBtn; fetchBtn; saveBtn }
                VStack(spacing: 8) {
                    HStack { cancelBtn; Spacer(); fetchBtn; saveBtn }
                    removeBtn
                }
            }
            .padding(14)
        }
        .macFrame(minWidth: 560, minHeight: 640)
        .onAppear(perform: load)
        .onDisappear { capabilitiesCopiedTask?.cancel() }
        .task {
            if connection.connector == .advanzia {
                await advanziaSettings.load(connectionID: connection.id, model: model)
            }
        }
        .confirmRemoveConnection($confirmRemove) { dismiss() }
        .confirmationDialog("Abrufweg umstellen?", isPresented: $confirmSwitch, titleVisibility: .visible) {
            Button("Umstellen") {
                if model.switchComdirectAccess(connection.id) { dismiss() }
            }
            Button("Abbrechen", role: .cancel) {}
        } message: {
            Text(connection.connector == .comdirect
                ? "GiroCrab ruft comdirect danach per FinTS ab. Die Bankleitzahl kommt aus der IBAN Ihrer Konten. Beim ersten Abruf werden PIN und Freigabe in der App erneut abgefragt. Er holt auch ältere Umsätze und kann länger dauern. Für Umsätze, die mehr als 90 Tage zurückliegen, verlangt die Bank meist eine TAN."
                : "GiroCrab ruft comdirect danach über die Schnittstelle der Bank ab. Dafür sind Client-ID und Client-Secret nötig.")
        }
        .confirmationDialog("Dokumente neu einsortieren?", isPresented: $confirmResort, titleVisibility: .visible) {
            Button("Neu einsortieren") {
                resorting = true
                Task {
                    await model.resortPortalDocuments(connection.id)
                    resorting = false
                }
            }
            Button("Abbrechen", role: .cancel) {}
        } message: {
            Text(isDkbFinTS
                ? "GiroCrab liest die vorhandenen Belege dieses Bankzugangs erneut und schlägt Depot-Aktivitäten daraus vor, auch solche, die Sie verworfen haben. Übernommene Aktivitäten bleiben."
                : "GiroCrab prüft die vorhandenen Belege dieses Bankzugangs erneut. Dabei können sich Dokumenttypen und manuell gewählte Ablagekonten ändern. Bestehende Buchungsverknüpfungen bleiben erhalten. Offene Belege können eine neue Verknüpfung erhalten, auch wenn Sie diese zuvor gelöst haben.")
        }
        .confirmationDialog("Historie neu aufbauen?", isPresented: $confirmRebuild, titleVisibility: .visible) {
            Button("Neu aufbauen") { model.resetTradeRepublicHistory(connection.id) }
            Button("Abbrechen", role: .cancel) {}
        } message: {
            Text("Die folgenden Abrufe holen Buchungen, Wertpapieraktivitäten und noch fehlende Dokumente nach. Das kann einige Abrufe dauern.")
        }
        .confirmationDialog("Sitzung löschen?", isPresented: Binding(get: { confirmClear != nil }, set: { if !$0 { confirmClear = nil } }),
                            titleVisibility: .visible, presenting: confirmClear) { kind in
            Button("Sitzung löschen", role: .destructive) {
                switch kind {
                case .portal:
                    let store = model.portalStoreID(connection.id)
                    Task { await model.forgetPortalSession(connection, storeID: store) }
                case .tradeRepublic:
                    model.clearSession(connection.id)
                    Task { await WebLoginSheet.clearAllTradeRepublicWebData() }
                    status = model.connectionStatus(connection.id)
                }
            }
            Button("Abbrechen", role: .cancel) {}
        } message: { _ in
            Text("Beim nächsten Abruf müssen Sie sich erneut anmelden und die Anmeldung in der App Ihrer Bank bestätigen.")
        }
        .fileImporter(isPresented: $importingKey, allowedContentTypes: [.data, .text, .plainText]) { result in
            if case .success(let url) = result {
                // Key and application ID belong together: the downloaded
                // file is named after the ID.
                if let key = try? EnableBankingKeyFile.read(url) {
                    values["enablebanking.private_key_pem"] = key.pem
                    revealed.insert("enablebanking.private_key_pem")
                    if let id = key.applicationID { values["enablebanking.application_id"] = id }
                }
            }
        }
        .fileDialogDefaultDirectory(EnableBankingKeyFile.downloadsFolder)
    }

    private var sectionTitle: String {
        switch connection.connector {
        case .volksbankKasselGoettingen, .direkt1822, .finTsGeneric: return "FinTS 3.0"
        case .comdirect: return "comdirect REST-API"
        case .payPal: return "PayPal REST-App"
        case .kontist: return "Kontist OAuth2-Client"
        case .bitcoin: return "Bitcoin-Server (Esplora)"
        case .ethereum: return "Ethereum-Server (JSON-RPC)"
        case .bunq: return "bunq API"
        case .bitpanda: return "Bitpanda Public API"
        case .ibkr: return "Interactive Brokers Flex Web Service"
        case .alteLeipziger: return "fin4u"
        case .bitcoinCore: return String(localized: "Bitcoin Core (eigener Knoten)")
        default: return "Enable Banking (PSD2)"
        }
    }

    private func sessionText(_ st: ConnectionStatus) -> String {
        guard let t = st.sessionSavedUnix else { return String(localized: "gespeichert") }
        let f = RelativeDateTimeFormatter()
        f.locale = .autoupdatingCurrent
        let relative = f.localizedString(for: Date(timeIntervalSince1970: TimeInterval(t)), relativeTo: Date())
        return String(localized: "gespeichert \(relative)")
    }

    @ViewBuilder
    private func field(_ key: String) -> some View {
        let entry = model.settingEntry(key)
        let label = entry?.label ?? settingLabels[key] ?? (key.hasPrefix("fints.url.") ? String(localized: "FinTS-URL") : key)
        let secret = AppModel.isSecretSetting(key, entry)
        VStack(alignment: .leading, spacing: 4) {
            if key.contains("private_key") {
                HStack {
                    Text(label)
                    Spacer()
                    Button("PEM-Datei wählen …") { importingKey = true }
                    revealButton(key)
                }
                if revealed.contains(key) {
                    TextEditor(text: binding(key))
                        .appFont(.caption, design: .monospaced)
                        .frame(height: 90)
                } else {
                    let stored = isEBAppKey(key) ? !(values[key] ?? "").isEmpty : entry?.hasValue == true
                    Text(stored ? "•••••• (gespeichert)" : "nicht gesetzt").foregroundStyle(Theme.secondary)
                }
            } else if secret {
                HStack {
                    Text(label)
                    Spacer()
                    if revealed.contains(key) {
                        TextField(label, text: binding(key)).labelsHidden().frame(maxWidth: 300).multilineTextAlignment(.trailing)
                    } else {
                        SecureField(label, text: binding(key)).labelsHidden().frame(maxWidth: 300).multilineTextAlignment(.trailing)
                    }
                    revealButton(key)
                }
            } else {
                // a prompt, so an empty field is visible (and clickable) in the grouped form
                TextField(label, text: binding(key), prompt: Text("nicht gesetzt"))
                    .autocorrectionDisabled()
            }
            if let help = entry?.help {
                Text(help).appFont(.caption2).foregroundStyle(Theme.secondary)
            }
            if key == Self.ebPemKey {
                Text("Gilt nur für diesen Bankzugang. Eine andere Anwendung braucht beim nächsten Abruf eine neue Zustimmung bei der Bank.")
                    .appFont(.caption2).foregroundStyle(Theme.secondary)
            }
        }
    }

    private func revealButton(_ key: String) -> some View {
        Button {
            if revealed.contains(key) {
                revealed.remove(key)
            } else {
                // PayPal fields hold this login's set already; the default must not slip in (#1846)
                if (values[key] ?? "").isEmpty, !isPayPalKey(key) {
                    values[key] = key == Self.ebPemKey ? model.connectionEnableBankingKey(connection.id) : model.revealSetting(key)
                }
                revealed.insert(key)
            }
        } label: {
            Image(systemName: revealed.contains(key) ? "eye.slash" : "eye")
        }
        .buttonStyle(.borderless)
        .help(revealed.contains(key) ? "Verbergen" : "Anzeigen")
        .accessibilityLabel(revealed.contains(key) ? Text("Verbergen") : Text("Anzeigen"))
    }

    private func binding(_ key: String) -> Binding<String> {
        Binding(get: { values[key] ?? "" }, set: { values[key] = $0 })
    }

    private var cancelBtn: some View {
        Button(hasChanges ? "Abbrechen" : "Schließen", role: .cancel) { dismiss() }.keyboardShortcut(.cancelAction)
    }
    private var saveBtn: some View {
        Button("Speichern") { saveAll() }
            .disabled(connection.connector == .advanzia && (advanziaSettings.busy || !advanziaSettings.loaded))
            .keyboardShortcut(.defaultAction).buttonStyle(.borderedProminent)
            .disabled(!hasChanges || selection.saving)
    }
    /// Something in the sheet differs from what was loaded (name, login, PIN, settings, account selection).
    private var hasChanges: Bool {
        let l = isTR ? normalizePhoneNumber(input: login) : login.trimmingCharacters(in: .whitespaces)
        if name != connection.displayName || l != connection.loginName { return true }
        if usesPin, storePin != (status?.hasPin ?? false) || !pin.isEmpty { return true }
        if values != initialValues { return true }
        if isFinTs, tanMedium.trimmingCharacters(in: .whitespaces) != initialTanMedium { return true }
        if isFinTs, customerID.trimmingCharacters(in: .whitespaces) != initialCustomerID { return true }
        if isFinTs, tanChoice.changed { return true }
        if documentsSupported, documentsFetch != initialDocumentsFetch { return true }
        if connection.connector == .sharinbox, rightsFetch != initialRightsFetch { return true }
        if syncSchedule != initialSyncSchedule { return true }
        if portalInSyncAll != initialPortalInSyncAll { return true }
        if inSyncAll != initialInSyncAll { return true }
        if fullHistory != initialFullHistory { return true }
        // Amex portal login (user name, password, save switch) and Advanzia (password, release method)
        // are not in `values`.
        if savesPortalLogin,
           storePortalLogin != initialStorePortalLogin || !pin.isEmpty
            || portalUser.trimmingCharacters(in: .whitespaces) != initialPortalUser { return true }
        if connection.connector == .advanzia, advanziaSettings.hasChanges { return true }
        // saving resolves a conflict with another device, even unchanged (#962)
        if model.enableBankingLoginHasConflict(connection.id) { return true }
        return selection.hasChanges
    }
    /// Mac: the trash in the list of connections removes it, so the sheet has no button for that.
    @ViewBuilder private var removeBtn: some View {
        #if !os(macOS)
        Button("Bankzugang entfernen …", role: .destructive) { confirmRemove = connection }
        #endif
    }
    /// Icon only: "Speichern & abrufen".
    private var fetchBtn: some View {
        Button { saveAll(thenSync: true) } label: { Image(systemName: "arrow.triangle.2.circlepath") }
            .help("Speichern & abrufen")
            .accessibilityLabel(Text("Speichern & abrufen"))
            .disabled(connection.connector == .advanzia && (advanziaSettings.busy || !advanziaSettings.loaded))
    }

    private func saveSyncScheduleIfChanged() -> Bool {
        if portalInSyncAll != initialPortalInSyncAll {
            guard model.setSyncAllIncludesPortal(connection.id, portalInSyncAll) else { return false }
            initialPortalInSyncAll = portalInSyncAll
        }
        if inSyncAll != initialInSyncAll {
            guard model.setSyncAllIncludes(connection.id, inSyncAll) else { return false }
            initialInSyncAll = inSyncAll
        }
        guard syncSchedule != initialSyncSchedule else { return true }
        guard model.setSyncSchedule(connection.id, syncSchedule) else { return false }
        initialSyncSchedule = syncSchedule
        return true
    }

    /// The TAN method goes before the rest (#2047): if it is not stored, the sheet keeps the
    /// draft, nothing else is written and "Speichern & abrufen" does not sync with the previous one.
    private func saveTanChoiceIfChanged() -> Bool {
        guard isFinTs else { return true }
        let id = connection.id
        return tanChoice.save { model.setFinTsTanChoice(id, $0) }
    }

    /// Before anything that fetches: the next sync must reach back as chosen (#1043).
    /// `force`: a fetch starts right away, so the shown period is stored even when it is the one
    /// loaded: a full sync that finished while the sheet was open has deleted the stored one.
    private func saveFullHistoryIfChanged(force: Bool = false) -> Bool {
        guard force || fullHistory != initialFullHistory else { return true }
        guard model.setFullHistory(connection.id, fullHistory) else { return false }
        initialFullHistory = fullHistory
        return true
    }

    /// The login's settings and the account selection, saved together; a fetch only starts after
    /// the selection is stored (a switched-off account must not be fetched).
    private func saveAll(thenSync: Bool = false) {
        guard saveTanChoiceIfChanged(), !thenSync || saveFullHistoryIfChanged(force: true) else { return }
        if connection.connector == .advanzia {
            guard saveSyncScheduleIfChanged(), saveFullHistoryIfChanged() else { return }
            Task { @MainActor in
                guard let updated = await advanziaSettings.save(connection: connection, name: name, login: login, model: model) else { return }
                dismiss()
                if thenSync { model.requestFullSync(updated) }
            }
            return
        }
        guard save() else { return }
        let id = connection.id
        let draft = selection
        Task { @MainActor in
            if await draft.saveIfChanged(model: model, connectionId: id) {
                if thenSync, let c = model.connections.first(where: { $0.id == id }) { model.requestFullSync(c) }
            } else if let message = draft.error {
                model.showError(String(localized: "Kontenauswahl nicht gespeichert"), message)
            }
        }
        dismiss()
    }

    private func load() {
        name = connection.displayName
        login = connection.loginName
        status = model.connectionStatus(connection.id)
        storePin = status?.hasPin ?? false
        if isC24 || ((isComdirect || isConsorsbankFinTS || isIngFinTS) && connection.connector == .finTsGeneric) { postbox = model.comdirectPostboxEnabled(connection.id) }
        if isC24 { c24All = model.c24AllAccounts(connection.id) }
        documentsSupported = model.documentsFetchSupported(connection.id)
        documentsFetch = model.documentsFetchEnabled(connection.id)
        initialDocumentsFetch = documentsFetch
        if connection.connector == .sharinbox {
            rightsFetch = model.sharinboxRightsEnabled(connection.id)
            initialRightsFetch = rightsFetch
        }
        syncSchedule = model.syncSchedule(connection.id)
        initialSyncSchedule = syncSchedule
        portalInSyncAll = model.syncAllIncludesPortal(connection.id)
        initialPortalInSyncAll = portalInSyncAll
        inSyncAll = model.syncAllIncludes(connection.id)
        initialInSyncAll = inSyncAll
        fullHistory = model.pendingFullHistory(connection.id)
        initialFullHistory = fullHistory
        if isFinTs {
            tanMedium = model.revealSetting(tanMediumKey)
            customerID = model.revealSetting(customerIDKey)
            tanFunctions = model.finTsTanFunctions(connection.id)
            tanChoice = TanChoiceDraft(model.finTsTanChoice(connection.id, offered: tanFunctions))
        }
        if savesPortalLogin {
            let storedUser = model.revealSetting(AppModel.portalLoginKey(connection.id))
            portalUser = connection.connector == .amazonVisa ? (AppModel.amazonVisaPortalEmail(storedUser) ?? "") : storedUser
            storePortalLogin = !AppDefaults.store.bool(forKey: AppModel.portalLoginAutofillDisabledKey(connection.id))
                && (status?.hasPin == true || !storedUser.isEmpty)
            initialPortalUser = portalUser
            initialStorePortalLogin = storePortalLogin
        }
        if (keys + advancedKeys).contains(where: isEBAppKey) {
            let id = model.connectionEnableBankingApp(connection.id)?.applicationId ?? ""
            let pem = model.connectionEnableBankingKey(connection.id)
            loadedEBApp = (id, pem)
            values[Self.ebIDKey] = id
            values[Self.ebPemKey] = pem
        }
        if connection.connector == .payPal {
            for (key, value) in model.payPalCredentials(connection.id) { values[key] = value }
        }
        for key in keys + advancedKeys + postboxKeys where !isEBAppKey(key) && !isPayPalKey(key) {
            let e = model.settingEntry(key)
            if e?.isSecret == true {
                values[key] = model.revealSetting(key)
            } else {
                values[key] = e?.value ?? model.revealSetting(key)
            }
        }
        initialValues = values
        initialTanMedium = tanMedium.trimmingCharacters(in: .whitespaces)
        initialCustomerID = customerID.trimmingCharacters(in: .whitespaces)
    }

    private func saveSettings(_ keys: [String]) {
        if keys.contains(where: isPayPalKey),
           AppModel.payPalCredentialKeys.contains(where: { (values[$0] ?? "") != (initialValues[$0] ?? "") }) {
            model.savePayPalCredentials(values, for: connection.id)
        }
        for key in keys where !isEBAppKey(key) && !isPayPalKey(key) {
            let v = values[key] ?? ""
            let current = (model.settingEntry(key)?.isSecret ?? false) ? model.revealSetting(key) : (model.settingEntry(key)?.value ?? "")
            if v != current {
                model.saveSetting(key, v)
            }
        }
    }

    /// A blank field preserves an existing vault secret, but cannot create one.
    static func portalPasswordReady(store: Bool, entered: String, hasSaved: Bool) -> Bool {
        !store || (entered.isEmpty ? hasSaved : !entered.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
    }

    /// Stores or clears the portal password without disturbing an existing alert.
    private func savePortalPin(_ value: String?) -> Bool {
        model.setConnectionPin(connection.id, value)
    }

    /// Legacy Amazon Visa credentials can be incomplete. An unrelated edit
    /// must neither validate nor rewrite them (including the opt-out flag).
    static func shouldSavePortalCredentials(amazonVisa: Bool, store: Bool, initialStore: Bool,
                                            user: String, initialUser: String, entered: String) -> Bool {
        !amazonVisa || store != initialStore || !entered.isEmpty
            || user.trimmingCharacters(in: .whitespacesAndNewlines) != initialUser
    }

    private func save() -> Bool {
        let saveCredentials = savesPortalLogin && Self.shouldSavePortalCredentials(
            amazonVisa: connection.connector == .amazonVisa, store: storePortalLogin,
            initialStore: initialStorePortalLogin, user: portalUser, initialUser: initialPortalUser, entered: pin)
        let portalEmail = AppModel.amazonVisaPortalEmail(portalUser)
        if saveCredentials, connection.connector == .amazonVisa, storePortalLogin, portalEmail == nil {
            model.errorMessage = String(localized: "Bitte die E-Mail für die Anmeldung eingeben.")
            return false
        }
        if saveCredentials, !Self.portalPasswordReady(
            store: storePortalLogin, entered: pin, hasSaved: model.connectionStatus(connection.id)?.hasPin == true
        ) {
            model.errorMessage = connection.connector == .amazonVisa
                ? String(localized: "Bitte den zu speichernden Zugangscode eingeben.")
                : String(localized: "Bitte das zu speichernde Passwort eingeben.")
            return false
        }
        guard saveTanChoiceIfChanged(), saveSyncScheduleIfChanged(), saveFullHistoryIfChanged() else { return false }
        if documentsSupported, documentsFetch != initialDocumentsFetch {
            model.setDocumentsFetch(connection.id, documentsFetch)
            initialDocumentsFetch = documentsFetch
        }
        if connection.connector == .sharinbox, rightsFetch != initialRightsFetch {
            model.setSharinboxRights(connection.id, rightsFetch)
            initialRightsFetch = rightsFetch
        }
        let l = isTR ? normalizePhoneNumber(input: login) : login.trimmingCharacters(in: .whitespaces)
        model.updateConnection(connection.id, name: name, login: l)
        if usesPin {
            if !storePin {
                model.setConnectionPin(connection.id, nil)
            } else if !pin.isEmpty {
                model.setConnectionPin(connection.id, pin)
            }
        }
        if saveCredentials {
            let key = AppModel.portalLoginKey(connection.id)
            let user = connection.connector == .amazonVisa
                ? (portalEmail ?? "") : portalUser.trimmingCharacters(in: .whitespaces)
            let disabledKey = AppModel.portalLoginAutofillDisabledKey(connection.id)
            if !storePortalLogin {
                guard savePortalPin(nil), model.setPortalLoginUser(connection.id, "") else {
                    // Keep the draft and disable autofill until clearing succeeds.
                    AppDefaults.store.set(true, forKey: disabledKey)
                    return false
                }
                AppDefaults.store.removeObject(forKey: disabledKey)
            } else {
                guard pin.isEmpty || savePortalPin(pin) else {
                    AppDefaults.store.set(true, forKey: disabledKey)
                    return false
                }
                if user != model.revealSetting(key), !model.setPortalLoginUser(connection.id, user) {
                    AppDefaults.store.set(true, forKey: disabledKey)
                    return false
                }
                AppDefaults.store.removeObject(forKey: disabledKey)
            }
        }
        saveSettings(keys + advancedKeys + postboxKeys)
        if (keys + advancedKeys).contains(where: isEBAppKey) {
            let id = (values[Self.ebIDKey] ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            let pem = (values[Self.ebPemKey] ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            if id != loadedEBApp.id.trimmingCharacters(in: .whitespacesAndNewlines)
                || pem != loadedEBApp.pem.trimmingCharacters(in: .whitespacesAndNewlines) {
                model.setConnectionEnableBankingApp(connection.id, applicationID: id, pem: pem)
            } else {
                // saved again unchanged: resolves a conflict with another device (#962)
                model.keepEnableBankingLoginApp(connection.id)
            }
        }
        if isFinTs {
            let medium = tanMedium.trimmingCharacters(in: .whitespaces)
            if medium != model.revealSetting(tanMediumKey) { model.saveSetting(tanMediumKey, medium) }
            let customer = customerID.trimmingCharacters(in: .whitespaces)
            // Changing the login can merge this connection into an older one.
            let survivor = model.connections.contains { $0.id == connection.id }
                ? connection.id
                : model.connections.first {
                    $0.connector == connection.connector && $0.bankCode == connection.bankCode
                        && $0.loginName.caseInsensitiveCompare(l.trimmingCharacters(in: .whitespaces)) == .orderedSame
                }?.id ?? connection.id
            let key = "fints.customer_id.\(survivor)"
            // An untouched field must not overwrite what the surviving login has.
            let former = model.revealSetting(key)
            if customer != initialCustomerID, customer != former {
                if !model.saveSetting(key, customer) { return false }
                if !former.isEmpty { BugReport.formerCustomerIDs.append(former) }
            }
        }
        pin = ""
        // the sheet can stay open (Speichern): what was saved is the new "unchanged"
        initialValues = values
        initialTanMedium = tanMedium.trimmingCharacters(in: .whitespaces)
        initialCustomerID = customerID.trimmingCharacters(in: .whitespaces)
        if connection.connector == .amazonVisa { portalUser = storePortalLogin ? (portalEmail ?? "") : "" }
        initialPortalUser = portalUser.trimmingCharacters(in: .whitespaces)
        initialStorePortalLogin = storePortalLogin
        return true
    }
}

// MARK: - Trade Republic in-app browser login (WKWebView)

/// Opens app.traderepublic.com/login in an embedded WKWebView (solves the AWS
/// WAF natively). As soon as the `tr_session` cookie appears in the window's
/// data store, the cookies are handed to the Rust core, which then opens the
/// WebSocket (connect 31 → cash → timelineTransactions).
///
/// The store lives in memory and ends with the window: the session is kept in
/// the vault only, as on Linux, not a second time in the browser's files.
struct WebLoginSheet: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    let connection: BankConnection
    @State private var found: String?
    @State private var info = String(localized: "Melden Sie sich wie gewohnt an (Telefonnummer, PIN, Code aus der App).")
    /// What earlier versions kept in the shared browser store is gone: only now
    /// the login page loads.
    @State private var storeCleared = false
    /// This window's own store, in memory only: a session found in it was set here.
    @State private var store = WKWebsiteDataStore.nonPersistent()
    /// Last automatic hand-over per login: if the core rejects a fresh session
    /// right away, the sheet comes back – then the user decides (no loop).
    @MainActor private static var lastAutoApply: [Int64: Date] = [:]

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 10) {
                SymbolTile(symbol: "safari", tint: connection.connector.tint, size: 28)
                VStack(alignment: .leading, spacing: 1) {
                    Text("Trade Republic – Anmeldung im Browser-Fenster").appFont(.headline)
                    Text(info).appFont(.caption).foregroundStyle(Theme.secondary)
                }
                Spacer()
                SyncBatchProgressLabel()
                if found != nil {
                    Label("Sitzung gefunden", systemImage: "checkmark.seal.fill").foregroundStyle(Theme.inflow).appFont(.caption)
                } else {
                    ProgressView().controlSize(.small)
                }
            }
            .padding(14)
            Divider()
            Group {
                if storeCleared {
                    TRWebView(url: URL(string: "https://app.traderepublic.com/login")!, phone: connection.loginName, store: store)
                } else {
                    ProgressView()
                }
            }
            .macFrame(minWidth: 720, minHeight: 620)
            Divider()
            // "Alle abrufen": cancelling skips this login (see SyncPromptButtons)
            // no dismiss(): see the setup sheet – the next login's sheet may be open already
            SyncPromptButtons(cancel: { model.cancelWebLogin() }) {
                Button {
                    if let c = found { model.applyBrowserSession(connection, cookies: c) }
                    dismiss()
                } label: {
                    Text("Sitzung übernehmen").frame(maxWidth: .infinity)
                }
                .keyboardShortcut(.defaultAction)
                .buttonStyle(.borderedProminent)
                .disabled(found == nil)
            }
            .padding(12)
        }
        .task {
            // Earlier versions signed in through the shared, persistent store and left
            // the session there: remove it for good.
            await Self.clearAllTradeRepublicWebData()
            storeCleared = true
            // Poll this window's cookie store until tr_session shows up.
            while !Task.isCancelled {
                if let c = await Self.trCookies(in: store), c.contains("tr_session=") {
                    if found == nil {
                        found = c
                        let recent = Self.lastAutoApply[connection.id].map { Date().timeIntervalSince($0) < 120 } ?? false
                        guard !recent else {
                            info = String(localized: "Sitzung gefunden – bitte „Sitzung übernehmen“ wählen.")
                            return
                        }
                        Self.lastAutoApply[connection.id] = Date()
                        info = String(localized: "Angemeldet – Sitzung wird übernommen …")
                        try? await Task.sleep(nanoseconds: 800_000_000)
                        guard !Task.isCancelled else { return }
                        model.applyBrowserSession(connection, cookies: c)
                        dismiss()
                    }
                    return
                }
                try? await Task.sleep(nanoseconds: 1_000_000_000)
            }
        }
    }

    /// Cookie or page host of Trade Republic itself: `traderepublic.com` or a
    /// subdomain (not `nottraderepublic.com`, not `traderepublic.com.evil.io`).
    static func isTradeRepublicHost(_ host: String?) -> Bool {
        guard var h = host?.lowercased() else { return false }
        if h.hasPrefix(".") { h.removeFirst() }
        if h.hasSuffix(".") { h.removeLast() }
        return h == "traderepublic.com" || h.hasSuffix(".traderepublic.com")
    }

    /// Removes everything earlier versions kept for traderepublic.com in the shared,
    /// persistent browser store: all cookies (tr_session, tr_refresh, …) and all
    /// website data records.
    @MainActor
    static func clearAllTradeRepublicWebData() async {
        let data = WKWebsiteDataStore.default()
        let cookieStore = data.httpCookieStore
        for c in await cookieStore.allCookies() where isTradeRepublicHost(c.domain) {
            await cookieStore.deleteCookie(c)
        }
        let types = WKWebsiteDataStore.allWebsiteDataTypes()
        let records = await data.dataRecords(ofTypes: types)
        await data.removeData(ofTypes: types, for: records.filter { isTradeRepublicHost($0.displayName) || $0.displayName.lowercased().contains("traderepublic.com") })
    }

    nonisolated static let earlierWebDataClearedKey = "girocrab.tradeRepublic.earlierWebDataCleared"

    /// Once per device, when the own vault opens: the login window may not open for
    /// weeks while the session in the vault is valid, and the copy earlier versions
    /// left in the shared store would stay that long.
    @MainActor
    static func clearEarlierWebDataOnce() async {
        guard !AppDefaults.store.bool(forKey: earlierWebDataClearedKey) else { return }
        await clearAllTradeRepublicWebData()
        AppDefaults.store.set(true, forKey: earlierWebDataClearedKey)
    }

    @MainActor
    static func trCookies(in store: WKWebsiteDataStore) async -> String? {
        let cookies = await store.httpCookieStore.allCookies()
        let tr = cookies.filter { isTradeRepublicHost($0.domain) }
        guard !tr.isEmpty else { return nil }
        return tr.map { "\($0.name)=\($0.value)" }.joined(separator: "; ")
    }
}

/// Pre-fills the saved +49… phone number into the Trade Republic login form
/// (React-controlled input: native value setter + input event), retrying while
/// the single-page app renders.
final class TRWebCoordinator: NSObject, WKNavigationDelegate {
    let phone: String
    init(phone: String) { self.phone = phone }

    /// `store` is the one `WebLoginSheet` polls for `tr_session` (in memory only). Desktop mode
    /// (Safari's "Request Desktop Website"): Trade Republic's web app shows an iPhone or iPad
    /// user agent only "get the app", without a login form (#2074); on macOS it changes nothing.
    @MainActor
    static func makeConfiguration(store: WKWebsiteDataStore) -> WKWebViewConfiguration {
        let cfg = WKWebViewConfiguration()
        cfg.websiteDataStore = store
        cfg.defaultWebpagePreferences.preferredContentMode = .desktop
        return cfg
    }

    // Same rule as the portal guard: https only in the main frame (the saved phone number
    // is filled in only on Trade Republic's own host, see below).
    func webView(_ webView: WKWebView, decidePolicyFor navigationAction: WKNavigationAction,
                 decisionHandler: @escaping @MainActor @Sendable (WKNavigationActionPolicy) -> Void) {
        let ok = !(navigationAction.targetFrame?.isMainFrame ?? true) || ConsentRedirect.allowsMainFrame(navigationAction.request.url)
        decisionHandler(ok ? .allow : .cancel)
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        // The phone number goes into Trade Republic's own form only (https).
        guard !phone.isEmpty, webView.url?.scheme == "https",
              WebLoginSheet.isTradeRepublicHost(webView.url?.host) else { return }
        // a JSON string literal (as on Linux): quotes, backslashes and line breaks in the
        // stored value cannot break the script
        guard let literal = (try? JSONEncoder().encode(phone)).flatMap({ String(data: $0, encoding: .utf8) }) else { return }
        let js = """
        (function fill(tries) {
          var el = document.querySelector('input[type="tel"], input[autocomplete="tel"], input[name*="phone" i], input[id*="phone" i]');
          if (!el) { if (tries > 0) setTimeout(function(){ fill(tries - 1); }, 500); return; }
          var v = \(literal);
          if (el.maxLength > 0 && el.maxLength < v.length && v.startsWith("+49")) v = v.substring(3);
          var setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
          setter.call(el, v);
          el.dispatchEvent(new Event('input', { bubbles: true }));
          el.dispatchEvent(new Event('change', { bubbles: true }));
        })(20);
        """
        webView.evaluateJavaScript(js, completionHandler: nil)
    }
}

#if os(macOS)
struct TRWebView: NSViewRepresentable {
    let url: URL
    var phone: String = ""
    let store: WKWebsiteDataStore
    func makeCoordinator() -> TRWebCoordinator { TRWebCoordinator(phone: phone) }
    func makeNSView(context: Context) -> WKWebView {
        let v = WKWebView(frame: .zero, configuration: TRWebCoordinator.makeConfiguration(store: store))
        v.navigationDelegate = context.coordinator
        v.load(URLRequest(url: url))
        return v
    }
    func updateNSView(_ nsView: WKWebView, context: Context) {}
}
#else
struct TRWebView: UIViewRepresentable {
    let url: URL
    var phone: String = ""
    let store: WKWebsiteDataStore
    func makeCoordinator() -> TRWebCoordinator { TRWebCoordinator(phone: phone) }
    func makeUIView(context: Context) -> WKWebView {
        let v = WKWebView(frame: .zero, configuration: TRWebCoordinator.makeConfiguration(store: store))
        v.navigationDelegate = context.coordinator
        v.load(URLRequest(url: url))
        return v
    }
    func updateUIView(_ uiView: WKWebView, context: Context) {}
}
#endif

/// HIG: removing a bank login deletes data for good, so it is always confirmed
/// (destructive button + Cancel + what gets lost).
struct RemoveConnectionConfirmation: ViewModifier {
    @Environment(AppModel.self) private var model
    @Binding var connection: BankConnection?
    var onRemoved: () -> Void = {}

    func body(content: Content) -> some View {
        content.confirmationDialog(
            Text("„\(connection?.displayName ?? "")“ entfernen?"),
            isPresented: Binding(get: { connection != nil }, set: { if !$0 { connection = nil } }),
            titleVisibility: .visible,
            presenting: connection
        ) { c in
            Button("Entfernen", role: .destructive) { model.removeConnection(c.id); onRemoved() }
            Button("Abbrechen", role: .cancel) {}
        } message: { _ in
            Text("Alle Konten dieses Bankzugangs werden samt Buchungen, Belegen und gespeicherten Zugangsdaten aus dem Tresor gelöscht. Das lässt sich nicht widerrufen.")
        }
    }
}

extension View {
    func confirmRemoveConnection(_ connection: Binding<BankConnection?>, onRemoved: @escaping () -> Void = {}) -> some View {
        modifier(RemoveConnectionConfirmation(connection: connection, onRemoved: onRemoved))
    }
}
