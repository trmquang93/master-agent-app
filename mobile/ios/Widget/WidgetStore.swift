import Foundation
import Security

/// A paired Mac as the app left it for the widget (`WidgetMac` in src/widget.rs).
struct PairedMac {
    let id: String
    let name: String
    /// the whole entry, as Rust reads it
    let json: String
}

/// What the widget reads and writes. Every rule about it is Rust's (`widgetView`, `widgetAsk`).
enum WidgetStore {
    /// nil: the Keychain could not be read, so who is paired is not known
    static func macs() -> [PairedMac]? {
        guard var q = Keychain.query("widget.macs") else { return nil }
        q[kSecReturnData as String] = true
        var found: CFTypeRef?
        let status = SecItemCopyMatching(q as CFDictionary, &found)
        if status == errSecItemNotFound { return [] }
        guard status == errSecSuccess, let data = found as? Data,
              let list = (try? JSONSerialization.jsonObject(with: data)) as? [[String: Any]] else { return nil }
        return list.compactMap { entry in
            guard let id = entry["id"] as? String, let text = try? JSONSerialization.data(withJSONObject: entry) else { return nil }
            return PairedMac(id: id, name: entry["name"] as? String ?? "Mac", json: String(decoding: text, as: UTF8.self))
        }
    }

    /// The Mac a widget was set to, else the first paired one.
    static func pick(_ id: String?) -> PairedMac? {
        let all = macs() ?? []
        return id.flatMap { id in all.first { $0.id == id } } ?? all.first
    }

    static func record(_ mac: String) -> String {
        Keychain.string("widget.\(mac)") ?? ""
    }

    /// The device key, where the app's `secure` plugin keeps it (the app's own access group, which the widget has too).
    private static func key(_ mac: String) -> String? {
        let q: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: "rustcanvas.secure",
            kSecAttrAccount as String: "device.\(mac)",
            kSecReturnData as String: true,
        ]
        var found: CFTypeRef?
        guard SecItemCopyMatching(q as CFDictionary, &found) == errSecSuccess, let data = found as? Data else { return nil }
        return String(decoding: data, as: UTF8.self)
    }

    private static let prepare: Void = setNative(native: PhoneNative())

    /// Ask the Mac, or with `lock` tell it to lock, and keep what it said.
    static func ask(_ mac: PairedMac, lock: Bool) async {
        guard let key = key(mac.id) else { return }
        _ = prepare
        let record = await withCheckedContinuation { done in
            DispatchQueue.global(qos: .userInitiated).async { done.resume(returning: widgetAsk(mac: mac.json, key: key, lock: lock, waitMs: 8000)) }
        }
        Keychain.set("widget.\(mac.id)", record)
    }

    /// A look of the widget's own, unless the Mac was heard in the last minute.
    static func refresh(_ mac: PairedMac) async {
        let said = (try? JSONSerialization.jsonObject(with: Data(record(mac.id).utf8))) as? [String: Any]
        let at = (said?["at"] as? NSNumber)?.uint64Value ?? 0
        let now = UInt64(Date().timeIntervalSince1970 * 1000)
        if now >= at && now - at < 60_000 { return }
        await ask(mac, lock: false)
    }
}
