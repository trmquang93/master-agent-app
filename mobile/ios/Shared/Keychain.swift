import Foundation
import Security

/// The items the app shares with its extensions (the `secure` plugin's shared scope).
enum Keychain {
    static func query(_ key: String) -> [String: Any]? {
        guard let group = Bundle.main.object(forInfoDictionaryKey: "RustCanvasKeychainGroup") as? String, !group.isEmpty else { return nil }
        return [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: "rustcanvas.secure.shared",
            kSecAttrAccount as String: key,
            kSecAttrAccessGroup as String: group,
        ]
    }

    static func string(_ key: String) -> String? {
        guard var q = query(key) else { return nil }
        q[kSecReturnData as String] = true
        var found: CFTypeRef?
        guard SecItemCopyMatching(q as CFDictionary, &found) == errSecSuccess, let data = found as? Data else { return nil }
        return String(decoding: data, as: UTF8.self)
    }

    static func json(_ key: String) -> Any? {
        string(key).flatMap { try? JSONSerialization.jsonObject(with: Data($0.utf8)) }
    }

    static func set(_ key: String, _ value: String) {
        guard let q = query(key) else { return }
        let data = Data(value.utf8)
        if SecItemUpdate(q as CFDictionary, [kSecValueData as String: data] as CFDictionary) == errSecItemNotFound {
            var item = q
            item[kSecValueData as String] = data
            item[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
            SecItemAdd(item as CFDictionary, nil)
        }
    }
}
