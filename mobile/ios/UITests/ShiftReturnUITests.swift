import notify
import XCTest

/// Shift+Return on a hardware keyboard, in the demo's chat: it sends as Send does, and Return stays a new line.
/// The screenshots go into the result, and into `SHOTS_DIR` when it is set.
final class ShiftReturnUITests: XCTestCase {
    private var app: XCUIApplication!
    /// The hardware Return key. `XCUIKeyboardKey.return` ("\r") types nothing into a text view on the simulator, "\n" does.
    private let returnKey = "\n"
    private var box: XCUIElement { app.textViews["composer:sample-mbp/shop/4"] }

    override func setUp() {
        executionTimeAllowance = 600
        continueAfterFailure = false
        // a session opens behind Face ID: the simulator is given an enrolled face, which then looks at it
        var token: Int32 = 0
        let enrolled = "com.apple.BiometricKit.enrollmentChanged"
        notify_register_check(enrolled, &token)
        notify_set_state(token, 1)
        notify_post(enrolled)
        app = XCUIApplication()
        // the demo, open on a chat; the canvas's buttons and texts as elements
        app.launchArguments = ["-autoplay", "3", "-rustCanvasA11y"]
        app.launch()
        var looks = 0
        while !box.waitForExistence(timeout: 1), looks < 30 {
            notify_post("com.apple.BiometricKit_Sim.pearl.match")
            looks += 1
        }
        XCTAssertTrue(box.exists, app.debugDescription)
        box.tap()
        // on iOS 26.3 the first Shift a test holds after a launch can be lost (the Return then arrives without it): a capital
        // typed and taken back first
        box.typeKey("k", modifierFlags: .shift)
        box.typeText(XCUIKeyboardKey.delete.rawValue)
        XCTAssertEqual(typed, "")
    }

    private var typed: String { box.value as? String ?? "" }

    /// Shift held while Return is pressed. `typeKey`'s own modifiers are dropped for this key on some runtimes (iOS 26.3).
    private func shiftReturn() {
        XCUIElement.perform(withKeyModifiers: .shift) { box.typeKey(returnKey, modifierFlags: []) }
    }

    /// The message is in the chat: the text is drawn outside the box.
    private func inChat(_ text: String) -> XCUIElement {
        app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", text)).firstMatch
    }

    private func shot(_ name: String) {
        let image = XCUIScreen.main.screenshot()
        let attachment = XCTAttachment(screenshot: image)
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
        if let dir = ProcessInfo.processInfo.environment["SHOTS_DIR"] {
            try? image.pngRepresentation.write(to: URL(fileURLWithPath: "\(dir)/\(name).png"))
        }
    }

    func testShiftReturnSends() {
        box.typeText("Also run the e2e tests")
        shot("send-1-typed")
        shiftReturn()
        let sent = inChat("Also run the e2e tests").waitForExistence(timeout: 5)
        shot("send-2-after-shift-return")
        XCTAssertTrue(sent, "not in the chat; the box holds \(typed.debugDescription)")
        XCTAssertFalse(typed.contains("e2e"), "still in the box: \(typed.debugDescription)")
        // the keyboard stays in the box
        box.typeText("and lint")
        XCTAssertEqual(typed, "and lint")
    }

    func testReturnIsStillANewLine() {
        box.typeText("one")
        box.typeKey(returnKey, modifierFlags: [])
        box.typeText("two")
        shot("return-new-line")
        XCTAssertEqual(typed, "one\ntwo")
        XCTAssertFalse(inChat("one").exists)
    }

    func testShiftReturnOnAnEmptyBoxDoesNothing() {
        shiftReturn()
        shot("empty-after-shift-return")
        box.typeText("x")
        // no new line went into the box (that nothing is sent is tests/shift_return.rs's)
        XCTAssertEqual(typed, "x")
    }

    func testShiftReturnSendsVietnamese() {
        let words = "Chạy lại kiểm thử được không"
        box.typeText(words)
        shiftReturn()
        XCTAssertTrue(inChat(words).waitForExistence(timeout: 5), "not in the chat; the box holds \(typed.debugDescription)")
        shot("vietnamese-sent")
    }
}
