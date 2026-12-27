import RustCanvasPluginKit
import WidgetKit

/// Swift half of the app's `widget` plugin (src/widget.rs): what the home-screen widget shows has changed.
final class WidgetPlugin: RustCanvasPlugin {
    let ns = "widget"
    let api: UInt32 = 1
    private var ctx: RustCanvasContext?

    func start(_ ctx: RustCanvasContext) { self.ctx = ctx }

    func call(_ call: RustCanvasCall) {
        guard call.op == "reload" else { ctx?.fail(call.token, "unknown op '\(call.op)'"); return }
        WidgetCenter.shared.reloadAllTimelines()
    }
}
