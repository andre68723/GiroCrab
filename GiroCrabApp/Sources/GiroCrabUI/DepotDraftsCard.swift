import SwiftUI
import GiroCrabCore

extension BankConnection {
    /// The bank states depot activities only in PDFs, which the core reads (`depot_documents::rule_for`): DKB via FinTS.
    var readsDepotStatements: Bool { connector == .finTsGeneric && bankCode == "12030000" }
}

/// Suggestions accepted in one step, to be taken back as a whole while the depot page is open.
struct DraftApproval: Equatable {
    let accountId: Int64
    let vaultRevision: Int
    /// `externalId` of the activities: they can be taken back without their document too.
    let activities: [String]
    var count: Int { activities.count }
}

/// Above the suggestions of a depot whose statements are read: adds PDFs, takes the last approval back.
/// Also there without any suggestion or activity.
struct DepotStatementsBar: View {
    let lastApproval: DraftApproval?
    let busy: Bool
    let undo: (DraftApproval) -> Void
    let add: ([URL]) -> Void
    let failed: (Error) -> Void
    @State private var picking = false

    var body: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 12) { approval; Spacer(minLength: 8); addButton }
            VStack(alignment: .leading, spacing: 8) { approval; addButton }
        }
        .disabled(busy)
        .fileImporter(isPresented: $picking, allowedContentTypes: [.pdf], allowsMultipleSelection: true) { result in
            switch result {
            case .success(let urls): add(urls)
            case .failure(let error): failed(error)
            }
        }
    }

    @ViewBuilder
    private var approval: some View {
        if let lastApproval {
            HStack(spacing: 8) {
                Label("\(lastApproval.count) Aktivitäten übernommen", systemImage: "checkmark.circle")
                    .appFont(.callout).foregroundStyle(Theme.secondary)
                Button("Rückgängig") { undo(lastApproval) }
                    .help("Entfernt diese Aktivitäten wieder. Die Vorschläge stehen danach erneut zur Entscheidung.")
            }
            .fixedSize()
        }
    }

    private var addButton: some View {
        Button { picking = true } label: { Label("Belege importieren …", systemImage: "plus.circle") }
            .help("PDF-Abrechnungen auswählen. GiroCrab speichert sie bei diesem Depot und schlägt daraus Aktivitäten vor.")
            .fixedSize()
    }
}

/// Activities read from a depot's PDF statements that wait for the user's approval (#2250), above
/// the activities (docs/DEPOT_UND_VERMOEGEN_UI.md). Nothing here is an activity yet.
struct DepotDraftsCard: View {
    @Environment(\.reportRedaction) private var redaction
    let drafts: [SecurityDraft]
    /// A decision is being stored: no second one meanwhile.
    let busy: Bool
    let approve: ([SecurityDraft]) -> Void
    let reject: (SecurityDraft) -> Void
    let showDocument: (SecurityDraft) -> Void

    /// Rows before "Alle anzeigen": a first fetch may bring years of statements.
    static let shortList = 5
    @State private var showsAll = false
    @State private var confirmAll = false

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ViewThatFits(in: .horizontal) {
                HStack(alignment: .firstTextBaseline, spacing: 12) { title; Spacer(minLength: 8); approveAll }
                VStack(alignment: .leading, spacing: 8) { title; approveAll }
            }
            .padding(.horizontal, 14).padding(.top, 12)
            Text("Aus gespeicherten Belegen gelesen. Erst wenn Sie einen Vorschlag übernehmen, zählt er als Aktivität dieses Depots.")
                .appFont(.caption).foregroundStyle(Theme.secondary)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.horizontal, 14).padding(.top, 4).padding(.bottom, 10)
            LazyVStack(spacing: 0) {
                // one document may give several
                ForEach(showsAll ? drafts : Array(drafts.prefix(Self.shortList)), id: \.transaction.externalId) { draft in
                    Rectangle().fill(Theme.border).frame(height: 1)
                    row(draft)
                }
            }
            if drafts.count > Self.shortList {
                Rectangle().fill(Theme.border).frame(height: 1)
                Button(showsAll ? "Weniger anzeigen" : "Alle anzeigen") { showsAll.toggle() }
                    .buttonStyle(.borderless)
                    .padding(.horizontal, 14).padding(.vertical, 10)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(Theme.card))
        .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).strokeBorder(Theme.border, lineWidth: 1))
        .confirmationDialog("Alle Vorschläge übernehmen?", isPresented: $confirmAll, titleVisibility: .visible) {
            Button("Alle übernehmen") { approve(drafts) }
            Button("Abbrechen", role: .cancel) {}
        } message: {
            Text("\(drafts.count) Vorschläge werden zu Aktivitäten dieses Depots.")
        }
    }

    private var title: some View {
        Text("Vorschläge aus Belegen (\(drafts.count))").appFont(.headline).foregroundStyle(Theme.text)
    }

    @ViewBuilder
    private var approveAll: some View {
        if drafts.count > 1 {
            Button("Alle übernehmen …") { confirmAll = true }.disabled(busy).fixedSize()
        }
    }

    private func row(_ draft: SecurityDraft) -> some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 12) { facts(draft); Spacer(minLength: 8); amounts(draft); actions(draft) }
            VStack(alignment: .leading, spacing: 8) {
                HStack(alignment: .top, spacing: 12) { facts(draft); Spacer(minLength: 8); amounts(draft) }
                actions(draft)
            }
        }
        .padding(.horizontal, 14).padding(.vertical, 8)
        .accessibilityElement(children: .contain)
    }

    private func facts(_ draft: SecurityDraft) -> some View {
        let t = draft.transaction
        let quantity = redaction.masking(String(localized: "\(NumberText.format(t.quantity)) Stück"), .amounts)
        return VStack(alignment: .leading, spacing: 2) {
            Text(DepotActivities.displayName(t)).sensitive(.securityNames)
                .appFont(.body, weight: .semibold).foregroundStyle(Theme.text).lineLimit(1)
            Text([DateText.medium(t.bookingDate), DepotActivities.kindTitle(t), quantity].joined(separator: " · "))
                .appFont(.callout, monospacedDigit: true).foregroundStyle(Theme.secondary).lineLimit(1)
        }
        // the name gives way, not the buttons
        .frame(minWidth: 160, idealWidth: 220, alignment: .leading)
    }

    private func amounts(_ draft: SecurityDraft) -> some View {
        let t = draft.transaction
        let costs = [(String(localized: "Gebühren"), t.feesCents), (String(localized: "Steuern"), t.taxesCents)]
            .filter { $0.1 != 0 }
            .map { "\($0.0) \(Money.format($0.1, currency: t.currency))" }
        return VStack(alignment: .trailing, spacing: 2) {
            Text(Money.format(t.valueCents, currency: t.currency))
                .appFont(.body, weight: .medium, monospacedDigit: true).foregroundStyle(Theme.text)
            if !costs.isEmpty {
                Text(costs.joined(separator: " · "))
                    .appFont(.caption, monospacedDigit: true).foregroundStyle(Theme.secondary)
            }
        }
        .fixedSize()
        .sensitive(.amounts)
    }

    private func actions(_ draft: SecurityDraft) -> some View {
        HStack(spacing: 10) {
            Button("Beleg anzeigen", systemImage: "doc.text.magnifyingglass") { showDocument(draft) }
                .labelStyle(.iconOnly)
                .buttonStyle(.borderless)
                .help("Beleg anzeigen")
            Button("Verwerfen") { reject(draft) }
                .help("Über „Dokumente neu einsortieren“ im Bankzugang erscheint der Vorschlag wieder")
            Button("Übernehmen") { approve([draft]) }
        }
        .disabled(busy)
        .fixedSize()
    }
}
