import RustCanvasPluginKit
import StoreKit
import UIKit

/// Swift half of the app's `review` plugin (src/review.rs): the App Store's own rating prompt. When to ask is the Rust app's to say; the
/// system decides whether anything is shown.
final class ReviewPlugin: RustCanvasPlugin {
    let ns = "review"
    let api: UInt32 = 1
    private var ctx: RustCanvasContext?

    func start(_ ctx: RustCanvasContext) {
        self.ctx = ctx
    }

    func call(_ call: RustCanvasCall) {
        guard call.op == "ask" else {
            ctx?.fail(call.token, "unknown op '\(call.op)'")
            return
        }
        DispatchQueue.main.async {
            let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
            guard let scene = scenes.first(where: { $0.activationState == .foregroundActive }) else { return }
            AppStore.requestReview(in: scene)
        }
    }
}
