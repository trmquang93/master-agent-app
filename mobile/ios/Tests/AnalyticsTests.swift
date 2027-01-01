import XCTest
@testable import MasterAgent

/// The Swift half of `analytics` drops anything outside the coarse list of `src/analytics.rs`.
final class AnalyticsTests: XCTestCase {
    func testOnlyCoarseEventsAndWordsPass() {
        XCTAssertEqual(AnalyticsPlugin.clean(name: "app_open", [:])?.isEmpty, true)
        XCTAssertEqual(AnalyticsPlugin.clean(name: "screen_view", ["screen": "chat"]) as? [String: String], ["screen": "chat"])
        XCTAssertEqual(AnalyticsPlugin.clean(name: "pairing_done", ["mode": "control"]) as? [String: String], ["mode": "control"])
        XCTAssertEqual(AnalyticsPlugin.clean(name: "paywall_result", ["result": "purchased"]) as? [String: String], ["result": "purchased"])
        XCTAssertNil(AnalyticsPlugin.clean(name: "screen_view", ["screen": "MacBook-Pro"]))
        XCTAssertNil(AnalyticsPlugin.clean(name: "screen_view", ["screen": "chat", "mac": "secret"]))
        XCTAssertNil(AnalyticsPlugin.clean(name: "chat_message", [:]))
        XCTAssertNil(AnalyticsPlugin.clean(name: "pairing_done", ["mode": "MacBook-Pro"]))
        XCTAssertNil(AnalyticsPlugin.clean(name: "feature_used", ["feature": "prompt"]))
    }
}
