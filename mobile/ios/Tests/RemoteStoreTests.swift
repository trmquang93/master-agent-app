import StoreKit
import StoreKitTest
import XCTest
@testable import MasterAgent

/// What the app says of the subscription, against the App Store's test stand-in (Remote.storekit): no account, no money.
final class RemoteStoreTests: XCTestCase {
    private var store: SKTestSession!

    override func setUp() async throws {
        executionTimeAllowance = 300
        store = try SKTestSession(configurationFileNamed: "Remote")
        store.resetToDefaultState()
        store.disableDialogs = true
        store.clearTransactions()
    }

    override func tearDown() async throws {
        // the app installed on this simulator stays a new buyer
        store.clearTransactions()
    }

    /// The store's stand-in tells of a change a moment after making it.
    private func state(_ what: String, _ until: ([String: Any]) -> Bool) async throws -> [String: Any] {
        var state = await RemotePlugin.state()
        for _ in 0..<150 where !until(state) {
            try await Task.sleep(for: .milliseconds(100))
            state = await RemotePlugin.state()
        }
        XCTAssertTrue(until(state), "never \(what): \(state.filter { $0.key != "jws" })")
        return state
    }

    /// One test: the free week is once per buyer, and the stand-in remembers the buyer.
    func testTheOfferABuyAFreshLookAndAPeriodThatEnded() async throws {
        var now = try await state("offered") { $0["trial"] as? Bool == true && $0["active"] as? Bool == false }
        XCTAssertEqual(now["price"] as? String, "$0.99")
        XCTAssertEqual(now["jws"] as? String, "")

        // (the payment sheet itself cannot be answered from a unit test: the stand-in's buyer buys)
        try await store.buyProduct(identifier: RemotePlugin.product)
        now = try await state("subscribed") { $0["active"] as? Bool == true }
        XCTAssertEqual(now["renews"] as? Bool, true)
        // what the relay is shown: a signed transaction, three parts
        let jws = now["jws"] as? String ?? ""
        XCTAssertEqual(jws.split(separator: ".").count, 3)
        XCTAssertGreaterThan(now["until"] as? UInt64 ?? 0, UInt64(Date().timeIntervalSince1970 * 1000))

        // a purchase made before (an earlier launch or install) is found with nothing to do
        let again = await RemotePlugin.state()
        XCTAssertEqual(again["jws"] as? String, jws)

        try store.expireSubscription(productIdentifier: RemotePlugin.product)
        // (whether the free week is offered again is Apple's answer, and the stand-in is late with it: not asserted)
        now = try await state("over") { $0["active"] as? Bool == false }
        XCTAssertEqual(now["jws"] as? String, "")
    }

    /// A code redeemed in the App Store's sheet arrives as a transaction nothing in the app asked for: the running app must hear of
    /// it and tell the Rust app, with no restart. (The stand-in's buyer redeems: the sheet cannot be answered from a unit test.)
    /// Named to run after the test above, which needs a buyer who never had anything.
    func testTheRedeemedCodeReachesTheRunningApp() async throws {
        let plugin = RemotePlugin()
        let heard = expectation(description: "the subscription is said to be on")
        heard.assertForOverFulfill = false
        plugin.tell = { name, payload in
            if name == "state", payload["active"] as? Bool == true, !(payload["jws"] as? String ?? "").isEmpty { heard.fulfill() }
        }
        plugin.listen()
        // the listener is a task of its own: a moment for it to be listening before the store's stand-in makes the purchase
        try await Task.sleep(for: .seconds(1))
        _ = try await store.buyProduct(identifier: RemotePlugin.product, options: [.codeOffer(referenceName: "free-month")])
        await fulfillment(of: [heard], timeout: 60)
        // the listener holds the plugin weakly, as in the app
        withExtendedLifetime(plugin) {}
    }
}
