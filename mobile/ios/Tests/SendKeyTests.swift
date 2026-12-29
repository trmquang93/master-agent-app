import UIKit
import XCTest
@testable import MasterAgent

/// An input method that still composes (marked text) keeps Shift+Return: nothing is sent from under it.
@MainActor
final class SendKeyTests: XCTestCase {
    func testMarkedTextKeepsTheKey() throws {
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.rootViewController = UIViewController()
        window.isHidden = false
        defer { window.isHidden = true }
        let text = UITextView(frame: CGRect(x: 0, y: 0, width: 200, height: 100))
        let fields = UIView()
        fields.addSubview(text)
        let view = SendKeyView(fields: fields)
        view.frame = CGRect(x: 0, y: 0, width: 300, height: 300)
        window.rootViewController?.view.addSubview(view)
        let action = try XCTUnwrap(view.keyCommands?.first?.action)

        XCTAssertFalse(view.canPerformAction(action, withSender: nil), "no field has the keyboard")
        window.makeKey()
        XCTAssertTrue(text.becomeFirstResponder())
        XCTAssertTrue(view.canPerformAction(action, withSender: nil))
        text.setMarkedText("にほん", selectedRange: NSRange(location: 3, length: 0))
        XCTAssertFalse(view.canPerformAction(action, withSender: nil), "composing")
        text.unmarkText()
        XCTAssertTrue(view.canPerformAction(action, withSender: nil))
    }
}
