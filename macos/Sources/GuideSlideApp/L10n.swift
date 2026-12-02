import Foundation
import Observation
import SwiftUI

struct GSLanguageMeta: Codable, Identifiable, Equatable {
    var id: String { code }
    let code: String
    let native: String
    let rtl: Bool
}

private struct GSI18nBundle: Codable {
    let languages: [GSLanguageMeta]
    let dict: [String: [String: String]]
}

/// Shared 20-language localization store powered directly by Rust's embedded `i18n_translations.json`
/// so Windows and macOS stay 100% in sync across all 20 languages (including Arabic RTL).
/// Static tables are `@ObservationIgnored` so reading `t(...)` only tracks `activeCode`.
@Observable
final class L10n {
    @ObservationIgnored private(set) var languages: [GSLanguageMeta] = []
    @ObservationIgnored private var dict: [String: [String: String]] = [:]
    var activeCode: String = "nl"
    var detectedSystemCode: String = "en"

    init() {
        let data = RustBridge.i18nDictionaryJSON()
        if let parsed = try? JSONDecoder().decode(GSI18nBundle.self, from: data) {
            self.languages = parsed.languages
            self.dict = parsed.dict
        }
    }

    var isRTL: Bool {
        languages.first(where: { $0.code == activeCode })?.rtl ?? false
    }

    var layoutDirection: LayoutDirection {
        isRTL ? .rightToLeft : .leftToRight
    }

    func nativeName(for code: String) -> String {
        languages.first(where: { $0.code == code })?.native ?? code.uppercased()
    }

    func t(_ key: String, fallback: String? = nil) -> String {
        let raw: String
        if let v = dict[activeCode]?[key], !v.isEmpty {
            raw = v
        } else if let v = dict["en"]?[key], !v.isEmpty {
            raw = v
        } else if let v = dict["nl"]?[key], !v.isEmpty {
            raw = v
        } else {
            raw = fallback ?? key
        }
        // Automatically adapt Windows keyboard/OS labels for macOS while sharing 1 dictionary
        return raw
            .replacingOccurrences(of: "Ctrl+V", with: "⌘V")
            .replacingOccurrences(of: "Ctrl+S", with: "⌘S")
            .replacingOccurrences(of: "Ctrl+C", with: "⌘C")
            .replacingOccurrences(of: "Windows", with: "macOS")
    }

    static var preferredOSLocale: String {
        Locale.preferredLanguages.first ?? Locale.current.identifier
    }
}
