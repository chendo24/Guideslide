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
@Observable
final class L10n {
    private(set) var languages: [GSLanguageMeta] = []
    private var dict: [String: [String: String]] = [:]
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
        if let v = dict[activeCode]?[key], !v.isEmpty {
            return v
        }
        if let v = dict["en"]?[key], !v.isEmpty {
            return v
        }
        if let v = dict["nl"]?[key], !v.isEmpty {
            return v
        }
        return fallback ?? key
    }

    static var preferredOSLocale: String {
        Locale.preferredLanguages.first ?? Locale.current.identifier
    }
}
