import FirebaseAnalytics
import FirebaseCore
import Foundation
import RustCanvasPluginKit

/// Swift half of the app's `analytics` plugin (src/analytics.rs): Firebase Analytics, coarse product events only.
///
/// FirebaseAnalyticsCore: no advertising identifier, no IDFV and no ad personalisation (Info.plist), and no tracking or ATT.
/// Debug builds stay out of the reports unless launched with `-analytics`; without GoogleService-Info.plist nothing starts.
final class AnalyticsPlugin: RustCanvasPlugin {
    let ns = "analytics"
    let api: UInt32 = 1
    private var active = false

    /// Events with no parameters, and events with one parameter whose values are a fixed list (src/analytics.rs).
    private static let bare: Set<String> = ["app_open", "paywall_view", "paywall_start"]
    private static let events: [String: (key: String, values: Set<String>)] = [
        "pairing_done": ("mode", ["control", "view"]),
        "screen_view": ("screen", ["home", "items", "settings", "workers", "chat", "item", "done", "mac", "pairing", "paired", "pair_fail", "consent", "update"]),
        "feature_used": ("feature", ["dictation", "unlock_mac", "model_picker", "account_switch", "usage", "attach", "photo", "file", "stop_turn", "open_link", "send_message", "answer_question", "notifications", "review_store", "diagnostics"]),
        "paywall_result": ("result", ["purchased", "restored", "redeemed", "pending", "cancelled", "failed"]),
    ]

    func start(_ ctx: RustCanvasContext) {
        var run = true
        #if DEBUG
        run = ProcessInfo.processInfo.arguments.contains("-analytics")
        #endif
        guard run, Bundle.main.url(forResource: "GoogleService-Info", withExtension: "plist") != nil else { return }
        if FirebaseApp.app() == nil { FirebaseApp.configure() }
        active = true
    }

    func call(_ call: RustCanvasCall) {
        guard active, call.op == "log" else { return }
        let args = call.args
        let name = args["name"] as? String ?? ""
        guard let params = Self.clean(name: name, args["params"] as? [String: Any] ?? [:]) else { return }
        #if DEBUG
        NSLog("[analytics] %@ %@", name, params.description)
        #endif
        Analytics.logEvent(name, parameters: params)
    }

    /// The fixed parameters of one event, or nil for an event or value not in the coarse list.
    static func clean(name: String, _ raw: [String: Any]) -> [String: Any]? {
        if bare.contains(name) { return [:] }
        guard let rule = events[name], let value = raw[rule.key] as? String, raw.count == 1, rule.values.contains(value) else { return nil }
        return [rule.key: value]
    }
}
