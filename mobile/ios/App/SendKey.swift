import RustCanvasPluginKit
import UIKit

/// The keys of a hardware keyboard. Shift+Return sends, as a tap on Send does; the others are the ones Rust lists for the
/// screen as it stands (src/shortcuts.rs), and holding ⌘ on an iPad shows their titles. This view holds the text fields'
/// views, so it is above the focused one in the responder chain and has a key before that view takes it; with no field
/// focused it takes the keyboard itself (no on-screen keyboard: it types nothing).
final class SendKeyView: UIView {
    var send: () -> Void = {}
    var shortcuts: (_ typing: Bool) -> [(chord: String, title: String)] = { _ in [] }
    var press: (String) -> Void = { _ in }

    init(fields: UIView...) {
        super.init(frame: .zero)
        fields.forEach(addSubview)
    }

    required init?(coder: NSCoder) { fatalError("not used") }

    override func layoutSubviews() {
        super.layoutSubviews()
        subviews.forEach { $0.frame = bounds }
    }

    /// Empty space belongs to the canvas below, as with the fields' layer.
    override func hitTest(_ point: CGPoint, with event: UIEvent?) -> UIView? {
        let v = super.hitTest(point, with: event)
        return v === self ? nil : v
    }

    override var canBecomeFirstResponder: Bool { true }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        DispatchQueue.main.async { self.claim() }
    }

    /// Keys reach only what is above the first responder: with none, it is this view. Never taken from another.
    func claim() {
        guard let window, window.rootViewController?.presentedViewController == nil, Self.firstResponder(in: window) == nil else { return }
        becomeFirstResponder()
    }

    override var keyCommands: [UIKeyCommand]? {
        let send = UIKeyCommand(title: "Send", action: #selector(shiftReturn), input: "\r", modifierFlags: .shift)
        let typing = typingInto != nil
        let listed = shortcuts(typing).compactMap { Self.command($0.chord, title: $0.title) }
        let commands = [send] + listed
        commands.forEach { $0.wantsPriorityOverSystemBehavior = true }
        return commands
    }

    /// "alt+cmd+up" as UIKit names it.
    static func command(_ chord: String, title: String) -> UIKeyCommand? {
        var parts = chord.components(separatedBy: "+")
        let key = parts.removeLast()
        var flags: UIKeyModifierFlags = []
        for part in parts {
            switch part {
            case "cmd": flags.insert(.command)
            case "shift": flags.insert(.shift)
            case "alt": flags.insert(.alternate)
            case "ctrl": flags.insert(.control)
            default: return nil
            }
        }
        let named = ["return": "\r", "esc": UIKeyCommand.inputEscape, "up": UIKeyCommand.inputUpArrow, "down": UIKeyCommand.inputDownArrow]
        guard let input = named[key] ?? (key.count == 1 ? key : nil) else { return nil }
        return UIKeyCommand(title: title, action: #selector(run(_:)), input: input, modifierFlags: flags, propertyList: chord)
    }

    /// While an input method still composes (marked text), every key is its own.
    override func canPerformAction(_ action: Selector, withSender sender: Any?) -> Bool {
        if action == #selector(shiftReturn) { return typingInto.map { $0.markedTextRange == nil } ?? false }
        if action == #selector(run(_:)) { return typingInto?.markedTextRange == nil }
        return super.canPerformAction(action, withSender: sender)
    }

    /// The text box being typed in; not text that is only selected.
    private var typingInto: UITextInput? {
        let first = Self.firstResponder(in: self)
        if let text = first as? UITextView, !text.isEditable { return nil }
        return first as? UITextInput
    }

    @objc private func shiftReturn() { send() }

    @objc private func run(_ command: UIKeyCommand) {
        if let chord = command.propertyList as? String { press(chord) }
    }

    private static func firstResponder(in view: UIView) -> UIView? {
        if view.isFirstResponder { return view }
        for child in view.subviews {
            if let found = firstResponder(in: child) { return found }
        }
        return nil
    }
}
