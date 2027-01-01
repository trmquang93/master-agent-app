import notify
import XCTest

/// The hardware keyboard's shortcuts in the demo, on an iPad. A screenshot before and after goes into the result, and into
/// `SHOTS_DIR` when it is set. XCUITest sends no Escape to an iPad simulator: ⌘[ stands for it here (`axe key 41` does send it). What each key does is tests/shortcuts.rs's; this is that the keys arrive.
final class ShortcutUITests: XCTestCase {
    private var app: XCUIApplication!

    override func setUp() {
        executionTimeAllowance = 600
        continueAfterFailure = false
        var token: Int32 = 0
        let enrolled = "com.apple.BiometricKit.enrollmentChanged"
        notify_register_check(enrolled, &token)
        notify_set_state(token, 1)
        notify_post(enrolled)
        XCUIDevice.shared.orientation = .landscapeLeft
        app = XCUIApplication()
        app.launchArguments = ["-autoplay", "3", "-rustCanvasA11y"]
        app.launch()
        var looks = 0
        while !box.waitForExistence(timeout: 1), looks < 30 {
            notify_post("com.apple.BiometricKit_Sim.pearl.match")
            looks += 1
        }
        XCTAssertTrue(box.exists, app.debugDescription)
    }

    /// The hardware Return key: `XCUIKeyboardKey.return` ("\r") does not arrive on the simulator, "\n" does (ShiftReturnUITests).
    private let returnKey = "\n"
    private var box: XCUIElement { app.textViews["composer:sample-mbp/shop/4"] }

    private func key(_ key: String, _ flags: XCUIElement.KeyModifierFlags = []) {
        app.typeKey(key, modifierFlags: flags)
        Thread.sleep(forTimeInterval: 1.2)
    }

    private func has(_ text: String) -> Bool {
        app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@ OR value CONTAINS %@", text, text)).firstMatch.waitForExistence(timeout: 10)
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

    /// No field has the keyboard here: the keys reach the app all the same.
    func testMoveAroundAndAnswer() {
        shot("01-start")
        key("2", .command)
        shot("02-cmd-2-second-master")
        XCTAssertTrue(has("docs-site"))
        key(XCUIKeyboardKey.upArrow.rawValue, [.command, .option])
        shot("03-alt-cmd-up")
        key("1", .control)
        shot("04-ctrl-1-worker-asks")
        XCTAssertTrue(has("Do you want to proceed"), app.debugDescription)
        key(returnKey)
        shot("05-return-without-choice")
        XCTAssertTrue(has("Do you want to proceed"), "Return alone answered")
        key(XCUIKeyboardKey.downArrow.rawValue)
        shot("06-down-chooses")
        key(XCUIKeyboardKey.upArrow.rawValue)
        shot("07-up-chooses-yes")
        key(returnKey)
        shot("08-return-answers")
        XCTAssertFalse(app.staticTexts["Do you want to proceed?"].exists)
        key("[", .command)
        shot("09-esc-back-to-master")
        XCTAssertTrue(box.exists == false && app.textViews["composer:sample-mbp/shop/1"].exists, "not the master's chat")
        key("j", .command)
        shot("10-cmd-j-next")
        key("\\", .command)
        shot("11-cmd-backslash-workers")
        key("\\", [.command, .shift])
        shot("12-shift-cmd-backslash-masters")
        key("\\", [.command, .shift])
        key(",", .command)
        shot("13-cmd-comma-settings")
        XCTAssertTrue(has("Settings"))
        key("[", .command)
        shot("14-esc-from-settings")
    }

    /// With the message box focused: what is typed stays text, the ⌘ keys still work.
    func testInTheMessageBox() {
        box.tap()
        box.typeText("Run the tests 12")
        XCTAssertEqual(box.value as? String, "Run the tests 12")
        shot("20-typed")
        key(returnKey, .command)
        shot("21-cmd-return-sent")
        XCTAssertTrue(has("Run the tests 12"))
        XCTAssertNotEqual(box.value as? String, "Run the tests 12")
        key("/", .command)
        shot("22-cmd-slash-commands")
        key("[", .command)
        shot("23-esc-closes-list")
        key("o", .command)
        shot("24-cmd-o-attach")
        key("[", .command)
        shot("25-esc-closes-sheet")
        key(".", .command)
        shot("26-cmd-period-stop")
    }
}
