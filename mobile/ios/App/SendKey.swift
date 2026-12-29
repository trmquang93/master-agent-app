import RustCanvasPluginKit
import UIKit

/// Shift+Return on a hardware keyboard sends, as a tap on Send does. This view holds the text fields' views, so it is above
/// the focused one in the responder chain and has the key before that view takes it as a new line. Plain Return stays
/// the text view's.
final class SendKeyView: UIView {
    var send: () -> Void = {}
    private let fields: UIView

    init(fields: UIView) {
        self.fields = fields
        super.init(frame: .zero)
        addSubview(fields)
    }

    required init?(coder: NSCoder) { fatalError("not used") }

    override func layoutSubviews() {
        super.layoutSubviews()
        fields.frame = bounds
    }

    /// Empty space belongs to the canvas below, as with the fields' layer.
    override func hitTest(_ point: CGPoint, with event: UIEvent?) -> UIView? {
        let v = super.hitTest(point, with: event)
        return v === self ? nil : v
    }

    override var keyCommands: [UIKeyCommand]? {
        let command = UIKeyCommand(title: "Send", action: #selector(shiftReturn), input: "\r", modifierFlags: .shift)
        command.wantsPriorityOverSystemBehavior = true
        return [command]
    }

    /// While an input method still composes (marked text), the key is its own.
    override func canPerformAction(_ action: Selector, withSender sender: Any?) -> Bool {
        guard action == #selector(shiftReturn) else { return super.canPerformAction(action, withSender: sender) }
        guard let input = Self.firstResponder(in: self) as? UITextInput else { return false }
        return input.markedTextRange == nil
    }

    @objc private func shiftReturn() { send() }

    private static func firstResponder(in view: UIView) -> UIView? {
        if view.isFirstResponder { return view }
        for child in view.subviews {
            if let found = firstResponder(in: child) { return found }
        }
        return nil
    }
}
