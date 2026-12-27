import RustCanvasPluginKit

/// Swift half of the app's `notes` plugin (src/notes.rs): removes the delivered notifications the app's rules say are over, and
/// keeps what is on screen for the ones that arrive (FrontNotes.swift).
final class NotesPlugin: RustCanvasPlugin {
    let ns = "notes"
    let api: UInt32 = 1
    private var ctx: RustCanvasContext?

    func start(_ ctx: RustCanvasContext) { self.ctx = ctx }

    func call(_ call: RustCanvasCall) {
        if call.op == "front" { return FrontNotes.shared.front = Front(call.args) }
        guard call.op == "tidy" else { ctx?.fail(call.token, "unknown op '\(call.op)'"); return }
        NoteCenter.remove((call.args["rules"] as? [[String: Any]] ?? []).compactMap { NoteRule($0) }) {}
    }
}
