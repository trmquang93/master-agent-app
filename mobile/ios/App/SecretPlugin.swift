import CryptoKit
import RustCanvasPluginKit
import UIKit

/// Swift half of the app's `secretinput` plugin (src/secret.rs). What is typed stays here: it is sealed to the Mac's one-time key and
/// only the sealed bytes go on. Nothing of it is stored, logged or copied.
final class SecretPlugin: NSObject, RustCanvasPlugin {
    let ns = "secretinput"
    let api: UInt32 = 1
    private var ctx: RustCanvasContext?
    private var sheet: SecretSheet?

    func start(_ ctx: RustCanvasContext) { self.ctx = ctx }

    func call(_ call: RustCanvasCall) {
        switch call.op {
        case "show":
            let next = SecretSheet(call.args) { [weak self] answer in self?.ctx?.emit("answer", answer) }
            let present = { [weak self] in
                var top = UIApplication.shared.connectedScenes.compactMap { ($0 as? UIWindowScene)?.keyWindow }.first?.rootViewController
                while let next = top?.presentedViewController { top = next }
                top?.present(next, animated: true)
                self?.sheet = next
            }
            if let old = sheet { sheet = nil; old.dismiss(animated: false, completion: present) } else { present() }
        case "close":
            sheet?.dismiss(animated: true)
            sheet = nil
        default:
            ctx?.fail(call.token, "unknown op '\(call.op)'")
        }
    }
}

/// What the Mac says about the request, in its own words, and one secure field.
final class SecretSheet: UIViewController, UITextFieldDelegate {
    private let args: [String: Any]
    private let done: ([String: Any]) -> Void
    private let field = UITextField()
    private let left = UILabel()
    private let send = UIButton(configuration: .filled())
    private var timer: Timer?
    private let until: Date

    init(_ args: [String: Any], done: @escaping ([String: Any]) -> Void) {
        self.args = args
        self.done = done
        until = Date().addingTimeInterval(((args["left_ms"] as? NSNumber)?.doubleValue ?? 0) / 1000)
        super.init(nibName: nil, bundle: nil)
        modalPresentationStyle = .pageSheet
        isModalInPresentation = true // a swipe is not an answer
    }

    required init?(coder: NSCoder) { fatalError("not from a storyboard") }

    private func text(_ string: String, _ style: UIFont.TextStyle, _ color: UIColor = .label, mono: Bool = false) -> UILabel {
        let label = UILabel()
        label.text = string
        label.numberOfLines = 0
        label.lineBreakMode = .byCharWrapping
        let base = UIFont.preferredFont(forTextStyle: style)
        label.font = mono ? .monospacedSystemFont(ofSize: base.pointSize, weight: .medium) : base
        label.adjustsFontForContentSizeCategory = true
        label.textColor = color
        return label
    }

    private func askerBox() -> UIView {
        let box = UIStackView()
        box.axis = .vertical
        box.spacing = 2
        box.isLayoutMarginsRelativeArrangement = true
        box.directionalLayoutMargins = .init(top: 12, leading: 14, bottom: 12, trailing: 14)
        box.backgroundColor = .secondarySystemBackground
        box.layer.cornerRadius = 12
        func add(_ string: String, _ style: UIFont.TextStyle, _ color: UIColor, above: CGFloat = 0) {
            let label = text(string, style, color)
            label.lineBreakMode = .byWordWrapping
            if above > 0 { box.setCustomSpacing(above, after: box.arrangedSubviews.last!) }
            box.addArrangedSubview(label)
        }
        let said = [("Which one", "note", UIFont.TextStyle.title3), ("It belongs to", "belongs_to", .body), ("Afterwards", "after", .body)]
            .compactMap { name, key, style in (args[key] as? String).flatMap { $0.isEmpty ? nil : (name, $0, style) } }
        if said.isEmpty {
            add("The asker did not say what it is for.", .body, .systemOrange)
            return box
        }
        add("THE ASKER SAYS · not checked by your Mac", .caption1, .secondaryLabel)
        for (name, words, style) in said {
            add(name, .caption1, .secondaryLabel, above: 10)
            add("“\(words)”", style, .label)
        }
        return box
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        let stack = UIStackView()
        stack.axis = .vertical
        stack.spacing = 10

        let title = text(args["title"] as? String ?? "A secret is asked for", .title2)
        title.lineBreakMode = .byWordWrapping
        stack.addArrangedSubview(title)
        let from = args["from"] as? String ?? ""
        let mac = args["mac"] as? String ?? "your Mac"
        let who = from.isEmpty ? "Asked by a process on \(mac) that is in no known pane" : "Asked by \(from), on \(mac)"
        let whoLabel = text(who, .subheadline, from.isEmpty ? .systemRed : .secondaryLabel)
        whoLabel.lineBreakMode = .byWordWrapping
        stack.addArrangedSubview(whoLabel)

        // what is asked and why, before anything else: the asker's words in a box of their own, never in the type of the Mac's facts
        stack.setCustomSpacing(16, after: stack.arrangedSubviews.last!)
        stack.addArrangedSubview(askerBox())
        stack.setCustomSpacing(20, after: stack.arrangedSubviews.last!)
        stack.addArrangedSubview(text("WHAT YOUR MAC WILL DO", .footnote, .label))

        for row in args["rows"] as? [[String]] ?? [] where row.count == 2 {
            stack.setCustomSpacing(16, after: stack.arrangedSubviews.last!)
            stack.addArrangedSubview(text(row[0].uppercased(), .caption1, .secondaryLabel))
            stack.setCustomSpacing(2, after: stack.arrangedSubviews.last!)
            stack.addArrangedSubview(text(row[1], .body, mono: true))
        }
        for warning in args["warnings"] as? [String] ?? [] {
            let label = text("⚠︎ " + warning, .footnote, .systemOrange)
            label.lineBreakMode = .byWordWrapping
            stack.addArrangedSubview(label)
        }

        let kind = args["kind"] as? String ?? "password"
        field.isSecureTextEntry = true
        field.textContentType = kind == "otp" ? .oneTimeCode : (kind == "password" ? .password : nil)
        field.keyboardType = kind == "otp" ? .numberPad : .asciiCapable
        field.autocorrectionType = .no
        field.spellCheckingType = .no
        field.autocapitalizationType = .none
        field.borderStyle = .roundedRect
        field.font = .preferredFont(forTextStyle: .title3)
        field.placeholder = ["otp": "Code", "token": "Token", "text": "Value"][kind] ?? "Password"
        field.accessibilityIdentifier = "secret-field"
        field.delegate = self
        field.returnKeyType = .send
        field.addTarget(self, action: #selector(changed), for: .editingChanged)
        stack.setCustomSpacing(20, after: stack.arrangedSubviews.last!)
        stack.addArrangedSubview(field)

        send.setTitle("Send to the Mac", for: .normal)
        send.addTarget(self, action: #selector(submit), for: .touchUpInside)
        send.isEnabled = false
        stack.addArrangedSubview(send)
        let refuse = UIButton(configuration: .gray(), primaryAction: UIAction(title: "Refuse") { [weak self] _ in self?.finish(["cancel": true]) })
        stack.addArrangedSubview(refuse)
        let block = UIButton(configuration: .plain(), primaryAction: UIAction(title: "Refuse, and ignore this pane") { [weak self] _ in self?.finish(["block": true]) })
        block.tintColor = .systemRed
        stack.addArrangedSubview(block)
        left.font = .preferredFont(forTextStyle: .caption1)
        left.textColor = .secondaryLabel
        left.textAlignment = .center
        stack.addArrangedSubview(left)

        let scroll = UIScrollView()
        scroll.keyboardDismissMode = .interactive
        scroll.translatesAutoresizingMaskIntoConstraints = false
        stack.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(scroll)
        scroll.addSubview(stack)
        NSLayoutConstraint.activate([
            scroll.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor),
            scroll.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            scroll.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor),
            stack.topAnchor.constraint(equalTo: scroll.contentLayoutGuide.topAnchor, constant: 24),
            stack.leadingAnchor.constraint(equalTo: scroll.frameLayoutGuide.leadingAnchor, constant: 20),
            stack.trailingAnchor.constraint(equalTo: scroll.frameLayoutGuide.trailingAnchor, constant: -20),
            stack.bottomAnchor.constraint(equalTo: scroll.contentLayoutGuide.bottomAnchor, constant: -16),
        ])
        tick()
        timer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in self?.tick() }
    }

    override func viewDidDisappear(_ animated: Bool) {
        super.viewDidDisappear(animated)
        timer?.invalidate()
        field.text = nil
    }

    private func tick() {
        let seconds = Int(until.timeIntervalSinceNow.rounded(.up))
        left.text = seconds > 0 ? "Waits \(seconds) s more" : "Too late: the Mac stopped waiting"
        if seconds <= 0 {
            field.text = nil
            field.isEnabled = false
            send.isEnabled = false
        }
    }

    @objc private func changed() {
        let bytes = field.text?.utf8.count ?? 0
        send.isEnabled = bytes > 0 && bytes <= 4096 && until.timeIntervalSinceNow > 0
    }

    func textFieldShouldReturn(_ textField: UITextField) -> Bool {
        submit()
        return false
    }

    @objc private func submit() {
        guard send.isEnabled, let value = field.text, let sealed = seal(value) else { return }
        finish(["epk": sealed.epk, "sealed": sealed.sealed])
    }

    private func finish(_ answer: [String: Any]) {
        field.text = nil
        var said = answer
        said["id"] = args["id"] as? String ?? ""
        done(said)
        dismiss(animated: true)
    }

    /// As `seal` in src/secret.rs and `open_secret` on the Mac.
    private func seal(_ value: String) -> (epk: String, sealed: String)? {
        let data = { (name: String) in Data(base64Encoded: self.args[name] as? String ?? "") ?? Data() }
        let id = args["id"] as? String ?? ""
        guard let hub = try? Curve25519.KeyAgreement.PublicKey(rawRepresentation: data("key")), data("device_key").count == 32 else { return nil }
        let mine = Curve25519.KeyAgreement.PrivateKey()
        guard let shared = try? mine.sharedSecretFromKeyAgreement(with: hub) else { return nil }
        let key = HKDF<SHA256>.deriveKey(inputKeyMaterial: SymmetricKey(data: shared.withUnsafeBytes { Data($0) }), salt: data("device_key"),
                                         info: Data("ma-hub/1 secret \(id)".utf8), outputByteCount: 32)
        let bytes = Data(value.utf8)
        var plain = Data([UInt8(bytes.count >> 8), UInt8(bytes.count & 255)]) + bytes
        plain.count = (plain.count + 255) / 256 * 256
        // the key seals this one message, so the nonce is zero
        guard let nonce = try? ChaChaPoly.Nonce(data: Data(count: 12)), let box = try? ChaChaPoly.seal(plain, using: key, nonce: nonce) else { return nil }
        return (mine.publicKey.rawRepresentation.base64EncodedString(), (box.ciphertext + box.tag).base64EncodedString())
    }
}
