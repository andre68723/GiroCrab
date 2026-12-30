import GiroCrabCore
import SwiftUI
import XCTest
@testable import GiroCrabUI

/// Activities read from PDF statements that wait for approval (#2250). All data is made up.
@MainActor
final class DepotDraftsCardTests: XCTestCase {
    private func draft(_ id: Int64) -> SecurityDraft {
        SecurityDraft(documentId: id, documentTitle: "Abrechnung", transaction: SecurityTransaction(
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

    func testALongListStartsShort() throws {
        let shown = try DrawnContent(card((1...8).map { draft($0) }))
        XCTAssertTrue(shown.contains("Musterfonds \(DepotDraftsCard.shortList)"), shown.text)
        XCTAssertFalse(shown.contains("Musterfonds \(DepotDraftsCard.shortList + 1)"), shown.text)
    }
}
