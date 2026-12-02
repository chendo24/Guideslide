import AppKit
import CGuideSlide
import CoreGraphics
import Foundation

/// Safe, thread-safe Swift wrapper over `libguideslide_core.a` (Rust FFI).
/// All C callback wrappers extend object lifetimes via `withExtendedLifetime` so Swift `-c release`
/// ARC optimization can never deallocate callback boxes early.
final class RustBridge: @unchecked Sendable {
    private let engine: OpaquePointer

    init(osLocale: String?) {
        let ptr: OpaquePointer? = if let loc = osLocale {
            loc.withCString { gs_engine_create($0) }
        } else {
            gs_engine_create(nil)
        }
        guard let valid = ptr else {
            fatalError("Failed to initialize GuideSlide Rust core engine.")
        }
        self.engine = valid
    }

    deinit {
        gs_engine_destroy(engine)
    }

    // MARK: - Static metadata

    static func appVersion() -> String {
        guard let raw = gs_app_version() else { return "0.6.1" }
        defer { gs_free_string(raw) }
        return String(cString: raw)
    }

    static func i18nDictionaryJSON() -> Data {
        guard let raw = gs_i18n_dictionary_json() else { return Data() }
        defer { gs_free_string(raw) }
        return Data(String(cString: raw).utf8)
    }

    static func aiBackendLabel() -> String {
        guard let raw = gs_ai_backend_label() else { return "CPU" }
        defer { gs_free_string(raw) }
        return String(cString: raw)
    }

    static func mp4QualitySpec(_ quality: String) -> GSMp4Spec? {
        let raw = quality.withCString { gs_mp4_quality_spec_json($0) }
        guard let ptr = raw else { return nil }
        defer { gs_free_string(ptr) }
        return try? JSONDecoder().decode(GSMp4Spec.self, from: Data(String(cString: ptr).utf8))
    }

    // MARK: - Snapshot & JSON Commands

    func snapshot() throws -> GSCoreSnapshot {
        try withExtendedLifetime(self) {
            guard let raw = gs_engine_snapshot_json(engine) else {
                throw NSError(domain: "GuideSlide", code: 1, userInfo: [NSLocalizedDescriptionKey: "Kon de status niet laden."])
            }
            defer { gs_free_string(raw) }
            let env = try decodeEnvelope(String(cString: raw))
            guard env.ok, let snap = env.snapshot else {
                throw NSError(domain: "GuideSlide", code: 2, userInfo: [NSLocalizedDescriptionKey: env.error ?? "Laden mislukt."])
            }
            return snap
        }
    }

    @discardableResult
    func dispatch(cmd: String, payload: [String: Any] = [:]) throws -> GSResponseEnvelope {
        try withExtendedLifetime(self) {
            let body: [String: Any] = ["cmd": cmd, "payload": payload]
            let data = try JSONSerialization.data(withJSONObject: body)
            guard let jsonStr = String(data: data, encoding: .utf8) else {
                throw NSError(domain: "GuideSlide", code: 3, userInfo: [NSLocalizedDescriptionKey: "Kon opdracht niet verwerken."])
            }
            let raw = jsonStr.withCString { gs_engine_dispatch_json(engine, $0) }
            guard let ptr = raw else {
                throw NSError(domain: "GuideSlide", code: 4, userInfo: [NSLocalizedDescriptionKey: "Geen antwoord ontvangen."])
            }
            defer { gs_free_string(ptr) }
            let env = try decodeEnvelope(String(cString: ptr))
            if !env.ok {
                throw NSError(domain: "GuideSlide", code: 5, userInfo: [NSLocalizedDescriptionKey: env.error ?? "Actie mislukt."])
            }
            return env
        }
    }

    @discardableResult
    func replaceStepImageRaw(stepId: String, imageData: Data) throws -> GSResponseEnvelope {
        try withExtendedLifetime(self) {
            let raw: UnsafeMutablePointer<CChar>? = stepId.withCString { sidPtr in
                imageData.withUnsafeBytes { rawBuf in
                    guard let base = rawBuf.bindMemory(to: UInt8.self).baseAddress else { return nil }
                    return gs_engine_replace_step_image_raw(engine, sidPtr, base, imageData.count)
                }
            }
            guard let ptr = raw else {
                throw NSError(domain: "GuideSlide", code: 6, userInfo: [NSLocalizedDescriptionKey: "Afbeelding opslaan mislukt."])
            }
            defer { gs_free_string(ptr) }
            let env = try decodeEnvelope(String(cString: ptr))
            if !env.ok {
                throw NSError(domain: "GuideSlide", code: 7, userInfo: [NSLocalizedDescriptionKey: env.error ?? "Afbeelding opslaan mislukt."])
            }
            return env
        }
    }

    // MARK: - Zero-PNG-Roundtrip Raw RGBA Image Rendering

    /// Renders a step screenshot directly from Rust as raw RGBA8888 pixels -> `NSImage`
    /// without re-encoding or re-decoding PNG (5-10x faster than PNG round-trip).
    func renderStepImage(stepId: String, thumb: Bool, includeBlur: Bool = true) -> NSImage? {
        withExtendedLifetime(self) {
            var w: UInt32 = 0
            var h: UInt32 = 0
            var len: Int = 0
            let ptr = stepId.withCString { cStr in
                gs_engine_render_step_rgba(engine, cStr, thumb, includeBlur, &w, &h, &len)
            }
            guard let valid = ptr, w > 0, h > 0, len >= Int(w * h * 4) else {
                if let p = ptr, len > 0 { gs_free_bytes(p, len) }
                return nil
            }
            let copy = Data(bytes: valid, count: len)
            gs_free_bytes(valid, len)

            let width = Int(w)
            let height = Int(h)
            let bytesPerRow = width * 4
            guard let provider = CGDataProvider(data: copy as CFData),
                  let cgImage = CGImage(
                      width: width,
                      height: height,
                      bitsPerComponent: 8,
                      bitsPerPixel: 32,
                      bytesPerRow: bytesPerRow,
                      space: CGColorSpaceCreateDeviceRGB(),
                      bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedLast.rawValue),
                      provider: provider,
                      decode: nil,
                      shouldInterpolate: true,
                      intent: .defaultIntent
                  ) else {
                return nil
            }
            return NSImage(cgImage: cgImage, size: NSSize(width: width, height: height))
        }
    }

    func renderCoverImage(dirName: String) -> NSImage? {
        withExtendedLifetime(self) {
            var len: Int = 0
            let ptr = dirName.withCString { cStr in
                gs_engine_render_cover_jpeg(engine, cStr, &len)
            }
            guard let valid = ptr, len > 0 else { return nil }
            let data = Data(bytes: valid, count: len)
            gs_free_bytes(valid, len)
            return NSImage(data: data)
        }
    }

    // MARK: - Exports

    func exportDocument(format: String, outputPath: String, profileId: String?) throws {
        try withExtendedLifetime(self) {
            let raw: UnsafeMutablePointer<CChar>? = format.withCString { fPtr in
                outputPath.withCString { oPtr in
                    if let pid = profileId {
                        return pid.withCString { pPtr in
                            gs_engine_export_document(engine, fPtr, oPtr, pPtr)
                        }
                    } else {
                        return gs_engine_export_document(engine, fPtr, oPtr, nil)
                    }
                }
            }
            guard let ptr = raw else {
                throw NSError(domain: "GuideSlide", code: 10, userInfo: [NSLocalizedDescriptionKey: "Exporteren is mislukt."])
            }
            defer { gs_free_string(ptr) }
            let env = try decodeEnvelope(String(cString: ptr))
            if !env.ok {
                throw NSError(domain: "GuideSlide", code: 11, userInfo: [NSLocalizedDescriptionKey: env.error ?? "Exporteren is mislukt."])
            }
        }
    }

    // MARK: - MP4 Frame Streaming

    private final class Mp4CallbackBox {
        let onFrame: (UnsafePointer<UInt8>, UInt32, UInt32, UInt32, UInt32) -> Bool
        let onProgress: (Float, String) -> Void
        init(
            onFrame: @escaping (UnsafePointer<UInt8>, UInt32, UInt32, UInt32, UInt32) -> Bool,
            onProgress: @escaping (Float, String) -> Void
        ) {
            self.onFrame = onFrame
            self.onProgress = onProgress
        }
    }

    func renderMp4Frames(
        quality: String,
        paceSecs: Float,
        profileId: String?,
        onFrame: @escaping (UnsafePointer<UInt8>, UInt32, UInt32, UInt32, UInt32) -> Bool,
        onProgress: @escaping (Float, String) -> Void
    ) throws {
        let box = Mp4CallbackBox(onFrame: onFrame, onProgress: onProgress)
        try withExtendedLifetime(self) {
            try withExtendedLifetime(box) {
                let ctx = Unmanaged.passUnretained(box).toOpaque()
                let frameCB: GsMp4FrameCallback = { rawCtx, rgbaPtr, w, h, idx, total in
                    guard let rawCtx, let rgbaPtr else { return false }
                    let b = Unmanaged<Mp4CallbackBox>.fromOpaque(rawCtx).takeUnretainedValue()
                    return b.onFrame(rgbaPtr, w, h, idx, total)
                }
                let progCB: GsProgressCallback = { rawCtx, frac, msgPtr in
                    guard let rawCtx else { return }
                    let b = Unmanaged<Mp4CallbackBox>.fromOpaque(rawCtx).takeUnretainedValue()
                    let msg = msgPtr.map { String(cString: $0) } ?? ""
                    b.onProgress(frac, msg)
                }

                let raw: UnsafeMutablePointer<CChar>? = quality.withCString { qPtr in
                    if let pid = profileId {
                        return pid.withCString { pPtr in
                            gs_engine_render_mp4_frames(engine, qPtr, paceSecs, pPtr, frameCB, progCB, ctx)
                        }
                    } else {
                        return gs_engine_render_mp4_frames(engine, qPtr, paceSecs, nil, frameCB, progCB, ctx)
                    }
                }
                guard let ptr = raw else {
                    throw NSError(domain: "GuideSlide", code: 20, userInfo: [NSLocalizedDescriptionKey: "Video maken is mislukt."])
                }
                defer { gs_free_string(ptr) }
                let env = try decodeEnvelope(String(cString: ptr))
                if !env.ok {
                    throw NSError(domain: "GuideSlide", code: 21, userInfo: [NSLocalizedDescriptionKey: env.error ?? "Video maken is mislukt."])
                }
            }
        }
    }

    // MARK: - Local AI & Photo Check

    private final class ProgressBox {
        let onProgress: (Float, String) -> Void
        init(_ onProgress: @escaping (Float, String) -> Void) {
            self.onProgress = onProgress
        }
    }

    func resetAICancel() {
        gs_ai_reset_cancel()
    }

    func cancelAI() {
        gs_ai_cancel()
    }

    func isAICancelled() -> Bool {
        gs_ai_is_cancelled()
    }

    func installAI(preset: String, onProgress: @escaping (Float, String) -> Void) throws -> String {
        let box = ProgressBox(onProgress)
        return try withExtendedLifetime(box) {
            let ctx = Unmanaged.passUnretained(box).toOpaque()
            let progCB: GsProgressCallback = { rawCtx, frac, msgPtr in
                guard let rawCtx else { return }
                let b = Unmanaged<ProgressBox>.fromOpaque(rawCtx).takeUnretainedValue()
                b.onProgress(frac, msgPtr.map { String(cString: $0) } ?? "")
            }
            let raw = preset.withCString { gs_ai_install($0, progCB, ctx) }
            guard let ptr = raw else {
                throw NSError(domain: "GuideSlide", code: 30, userInfo: [NSLocalizedDescriptionKey: "Downloaden is mislukt."])
            }
            defer { gs_free_string(ptr) }
            let env = try decodeEnvelope(String(cString: ptr))
            if !env.ok {
                throw NSError(domain: "GuideSlide", code: 31, userInfo: [NSLocalizedDescriptionKey: env.error ?? "Downloaden is mislukt."])
            }
            return env.message ?? "Schrijfhulp staat klaar op je Mac."
        }
    }

    func polishAI(
        singleStepId: String?,
        analyses: [GSScreenshotAnalysis],
        offlineOnly: Bool,
        onProgress: @escaping (Float, String) -> Void
    ) throws -> GSResponseEnvelope {
        let analysesData = try JSONEncoder().encode(analyses)
        let analysesStr = String(data: analysesData, encoding: .utf8) ?? "[]"
        let box = ProgressBox(onProgress)
        return try withExtendedLifetime(self) {
            try withExtendedLifetime(box) {
                let ctx = Unmanaged.passUnretained(box).toOpaque()
                let progCB: GsProgressCallback = { rawCtx, frac, msgPtr in
                    guard let rawCtx else { return }
                    let b = Unmanaged<ProgressBox>.fromOpaque(rawCtx).takeUnretainedValue()
                    b.onProgress(frac, msgPtr.map { String(cString: $0) } ?? "")
                }
                let raw: UnsafeMutablePointer<CChar>? = analysesStr.withCString { aPtr in
                    if let sid = singleStepId {
                        return sid.withCString { sPtr in
                            gs_engine_ai_polish(engine, sPtr, aPtr, offlineOnly, progCB, ctx)
                        }
                    } else {
                        return gs_engine_ai_polish(engine, nil, aPtr, offlineOnly, progCB, ctx)
                    }
                }
                guard let ptr = raw else {
                    throw NSError(domain: "GuideSlide", code: 32, userInfo: [NSLocalizedDescriptionKey: "Herschrijven is mislukt."])
                }
                defer { gs_free_string(ptr) }
                let env = try decodeEnvelope(String(cString: ptr))
                if !env.ok {
                    throw NSError(domain: "GuideSlide", code: 33, userInfo: [NSLocalizedDescriptionKey: env.error ?? "Herschrijven is mislukt."])
                }
                return env
            }
        }
    }

    // MARK: - Open-Source OTA Updater

    func checkForUpdates() throws -> GSUpdateCheckResult {
        guard let raw = gs_updater_check() else {
            throw NSError(domain: "GuideSlide", code: 40, userInfo: [NSLocalizedDescriptionKey: "Kon niet controleren op updates."])
        }
        defer { gs_free_string(raw) }
        let env = try decodeEnvelope(String(cString: raw))
        guard env.ok, let info = env.update else {
            throw NSError(domain: "GuideSlide", code: 41, userInfo: [NSLocalizedDescriptionKey: env.error ?? "Kon niet controleren op updates."])
        }
        return info
    }

    func downloadAndOpenUpdate(info: GSUpdateCheckResult, onProgress: @escaping (Float, String) -> Void) throws {
        let data = try JSONEncoder().encode(info)
        let jsonStr = String(data: data, encoding: .utf8) ?? "{}"
        let box = ProgressBox(onProgress)
        try withExtendedLifetime(box) {
            let ctx = Unmanaged.passUnretained(box).toOpaque()
            let progCB: GsProgressCallback = { rawCtx, frac, msgPtr in
                guard let rawCtx else { return }
                let b = Unmanaged<ProgressBox>.fromOpaque(rawCtx).takeUnretainedValue()
                b.onProgress(frac, msgPtr.map { String(cString: $0) } ?? "")
            }
            let raw = jsonStr.withCString { gs_updater_download_and_open($0, progCB, ctx) }
            guard let ptr = raw else {
                throw NSError(domain: "GuideSlide", code: 42, userInfo: [NSLocalizedDescriptionKey: "Update downloaden is mislukt."])
            }
            defer { gs_free_string(ptr) }
            let env = try decodeEnvelope(String(cString: ptr))
            if !env.ok {
                throw NSError(domain: "GuideSlide", code: 43, userInfo: [NSLocalizedDescriptionKey: env.error ?? "Update downloaden is mislukt."])
            }
        }
    }

    func cancelUpdate() {
        gs_updater_cancel()
    }

    // MARK: - Internal decoder

    private func decodeEnvelope(_ jsonString: String) throws -> GSResponseEnvelope {
        try JSONDecoder().decode(GSResponseEnvelope.self, from: Data(jsonString.utf8))
    }
}
