import GiroCrabCore
import SwiftUI
import XCTest
@testable import GiroCrabUI

/// Activities read from PDF statements that wait for approval (#2250). All data is made up.
@MainActor
final class DepotDraftsCardTests: XCTestCase {
    private func draft(_ id: Int64, document: Int64? = nil) -> SecurityDraft {
        SecurityDraft(documentId: document ?? id, documentTitle: "Abrechnung", transaction: SecurityTransaction(
            id: 0, accountId: 0, externalId: "beleg:dkb:\(id)", bookingDate: "2026-10-05", settlementDate: "2026-10-07",
            isin: "IE00B0000000", wkn: "A0B1C2", name: "Musterfonds \(id)", direction: .buy, quantity: 2.5,
            priceCents: 40013, currency: "EUR", valueCents: 100_031, feesCents: 150, taxesCents: 0,
            accruedInterestCents: 0, fxRate: nil, bookingText: "Kauf (Sparplan)", cashTransactionId: nil))
    }

    private func card(_ drafts: [SecurityDraft], width: CGFloat = 900) -> some View {
        DepotDraftsCard(drafts: drafts, busy: false, approve: { _ in }, reject: { _ in }, showDocument: { _ in })
            .frame(width: width)
    }

    func testShowsWhatWillBeStoredAndHidesItInAReport() throws {
        let amounts = [Money.format(100_031, currency: "EUR"), Money.format(150, currency: "EUR"), NumberText.format(2.5)]
        for width in [900.0, 340.0] {
            let shown = try DrawnContent(card([draft(1)], width: width))
            for text in amounts + ["Musterfonds 1"] { XCTAssertTrue(shown.contains(text), "\(text) in \(shown.text)") }

            let hidden = try DrawnContent(card([draft(1)], width: width).environment(\.reportRedaction, [.amounts, .labels]))
            for text in amounts + ["Musterfonds 1"] { XCTAssertFalse(hidden.contains(text), "\(text) in \(hidden.text)") }
            XCTAssertTrue(hidden.contains(DateText.medium("2026-10-05")), hidden.text)
        }
    }

    func testStatementsCanAlwaysBeAddedAndTheLastApprovalTakenBack() throws {
        func bar(_ approval: DraftApproval?, width: CGFloat = 900) -> some View {
            DepotStatementsBar(lastApproval: approval, busy: false, undo: { _ in }, add: { _ in }, failed: { _ in })
                .frame(width: width)
        }
        let add = String(localized: "Belege importieren …"), undo = String(localized: "Rückgängig")
        let empty = try DrawnContent(bar(nil))
        XCTAssertTrue(empty.contains(add), empty.text)
        XCTAssertFalse(empty.contains(undo), empty.text)
        for width in [900.0, 340.0] {
            let shown = try DrawnContent(bar(DraftApproval(accountId: 1, vaultRevision: 0, activities: ["a", "b", "c"]), width: width))
            for text in [add, undo, String(localized: "\(3) Aktivitäten übernommen")] {
                XCTAssertTrue(shown.contains(text), "\(text) in \(shown.text)")
            }
        }
    }

    func testTheImportSummaryNamesOnlyWhatHappened() {
        XCTAssertEqual(AppModel.importSummary([.draft, .draft]), String(localized: "\(2) neue Vorschläge"))
        let all = AppModel.importSummary([.draft, .otherDepot, .noDraft, .alreadyStored])
        XCTAssertEqual(all.components(separatedBy: " · ").count, 4, all)
    }

    func testEveryActivityOfADocumentHasItsRow() throws {
        let shown = try DrawnContent(card([draft(1, document: 7), draft(2, document: 7)]))
        for name in ["Musterfonds 1", "Musterfonds 2"] { XCTAssertTrue(shown.contains(name), "\(name) in \(shown.text)") }
    }

    func testALongListStartsShort() throws {
        let shown = try DrawnContent(card((1...8).map { draft($0) }))
        XCTAssertTrue(shown.contains("Musterfonds \(DepotDraftsCard.shortList)"), shown.text)
        XCTAssertFalse(shown.contains("Musterfonds \(DepotDraftsCard.shortList + 1)"), shown.text)
    }

    func testOnlyActivitiesWithAStoredStatementShowItsSymbol() throws {
        var activities = [draft(1).transaction, draft(2).transaction]
        (activities[0].id, activities[1].id) = (1, 2)
        func list(_ documents: [Int64: Int64], width: CGFloat) -> DepotActivitiesView {
            DepotActivitiesView(all: activities, shown: activities, filter: .constant(.all), year: .constant(nil),
                                sort: .constant(ActivitySort()), query: "", periodTitle: "", wide: width > 860, documents: documents)
        }
        func symbol(_ activity: SecurityTransaction, _ documents: [Int64: Int64]) throws -> Bool {
            // not clear: a picture of nothing has no alpha channel and counts as ink
            try drawsColor(Color.black.opacity(0.1).frame(width: 40, height: 40).overlay { list(documents, width: 1100).documentButton(activity) }, .opaqueInk)
        }
        XCTAssertTrue(try symbol(activities[0], [1: 7]))
        XCTAssertFalse(try symbol(activities[1], [1: 7]))
        XCTAssertFalse(try symbol(activities[0], [:]), "the statement was deleted")

        // the column takes its place only in depots with such activities
        let model = AppModel(options: LaunchOptions(arguments: ["--demo-seed"], environment: [:]))
        let amount = Money.format(100_031, currency: "EUR")
        for width in [1100.0, 600.0] {
            func place(_ documents: [Int64: Int64]) throws -> CGFloat {
                try DrawnContent(list(documents, width: width).environment(model).frame(width: width)).frame(of: amount).maxX
            }
            XCTAssertLessThan(try place([1: 7]), try place([:]) - 20, "\(width)")
        }
    }
}
