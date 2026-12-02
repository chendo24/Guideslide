import CGuideSlide
import Foundation

/// Safe, thread-safe Swift wrapper over `libguideslide_core.a` (Rust FFI).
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
        guard let raw = gs_app_version() else { return "0.6.0" }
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
        guard let raw = gs_engine_snapshot_json(engine) else {
            throw NSError(domain: "GuideSlide", code: 1, userInfo: [NSLocalizedDescriptionKey: "Geen snapshot van Rust ontvangen."])
        }
        defer { gs_free_string(raw) }
        let env = try decodeEnvelope(String(cString: raw))
        guard env.ok, let snap = env.snapshot else {
            throw NSError(domain: "GuideSlide", code: 2, userInfo: [NSLocalizedDescriptionKey: env.error ?? "Snapshot mislukt."])
        }
        return snap
    }

    @discardableResult
    func dispatch(cmd: String, payload: [String: Any] = [:]) throws -> GSResponseEnvelope {
        let body: [String: Any] = ["cmd": cmd, "payload": payload]
        let data = try JSONSerialization.data(withJSONObject: body)
        guard let jsonStr = String(data: data, encoding: .utf8) else {
            throw NSError(domain: "GuideSlide", code: 3, userInfo: [NSLocalizedDescriptionKey: "Kon opdracht niet serialiseren."])
        }
        let raw = jsonStr.withCString { gs_engine_dispatch_json(engine, $0) }
        guard let ptr = raw else {
            throw NSError(domain: "GuideSlide", code: 4, userInfo: [NSLocalizedDescriptionKey: "Geen antwoord van Rust-engine."])
        }
        defer { gs_free_string(ptr) }
        let env = try decodeEnvelope(String(cString: ptr))
        if !env.ok {
            throw NSError(domain: "GuideSlide", code: 5, userInfo: [NSLocalizedDescriptionKey: env.error ?? "Actie mislukt."])
        }
        return env
    }

    // MARK: - Native Image Rendering (zero base64)

    func renderStepPNG(stepId: String, thumb: Bool, includeBlur: Bool = true) -> Data? {
        var len: Int = 0
        let ptr = stepId.withCString { cStr in
            gs_engine_render_step_png(engine, cStr, thumb, includeBlur, &len)
        }
        guard let valid = ptr, len > 0 else { return nil }
        defer { gs_free_bytes(valid, len) }
        return Data(bytes: valid, count: len)
    }

    func renderCoverJPEG(dirName: String) -> Data? {
        var len: Int = 0
        let ptr = dirName.withCString { cStr in
            gs_engine_render_cover_jpeg(engine, cStr, &len)
        }
        guard let valid = ptr, len > 0 else { return nil }
        defer { gs_free_bytes(valid, len) }
        return Data(bytes: valid, count: len)
    }

    // MARK: - Exports

    func exportDocument(format: String, outputPath: String, profileId: String?) throws {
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
            throw NSError(domain: "GuideSlide", code: 10, userInfo: [NSLocalizedDescriptionKey: "Export mislukt."])
        }
        defer { gs_free_string(ptr) }
        let env = try decodeEnvelope(String(cString: ptr))
        if !env.ok {
            throw NSError(domain: "GuideSlide", code: 11, userInfo: [NSLocalizedDescriptionKey: env.error ?? "Export mislukt."])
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
            throw NSError(domain: "GuideSlide", code: 20, userInfo: [NSLocalizedDescriptionKey: "Video-rendering mislukt."])
        }
        defer { gs_free_string(ptr) }
        let env = try decodeEnvelope(String(cString: ptr))
        if !env.ok {
            throw NSError(domain: "GuideSlide", code: 21, userInfo: [NSLocalizedDescriptionKey: env.error ?? "Video-rendering mislukt."])
        }
    }

    // MARK: - Local AI (Metal GPU) & Photo Check

    private final class ProgressBox {
        let onProgress: (Float, String) -> Void
        init(_ onProgress: @escaping (Float, String) -> Void) {
            self.onProgress = onProgress
        }
    }

    func installAI(preset: String, onProgress: @escaping (Float, String) -> Void) throws -> String {
        let box = ProgressBox(onProgress)
        let ctx = Unmanaged.passUnretained(box).toOpaque()
        let progCB: GsProgressCallback = { rawCtx, frac, msgPtr in
            guard let rawCtx else { return }
            let b = Unmanaged<ProgressBox>.fromOpaque(rawCtx).takeUnretainedValue()
            b.onProgress(frac, msgPtr.map { String(cString: $0) } ?? "")
        }
        let raw = preset.withCString { gs_ai_install($0, progCB, ctx) }
        guard let ptr = raw else {
            throw NSError(domain: "GuideSlide", code: 30, userInfo: [NSLocalizedDescriptionKey: "AI-download mislukt."])
        }
        defer { gs_free_string(ptr) }
        let env = try decodeEnvelope(String(cString: ptr))
        if !env.ok {
            throw NSError(domain: "GuideSlide", code: 31, userInfo: [NSLocalizedDescriptionKey: env.error ?? "AI-download mislukt."])
        }
        return env.message ?? "Schrijfhulp geïnstalleerd."
    }

    func cancelAI() {
        gs_ai_cancel()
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
            throw NSError(domain: "GuideSlide", code: 32, userInfo: [NSLocalizedDescriptionKey: "Herschrijven mislukt."])
        }
        defer { gs_free_string(ptr) }
        let env = try decodeEnvelope(String(cString: ptr))
        if !env.ok {
            throw NSError(domain: "GuideSlide", code: 33, userInfo: [NSLocalizedDescriptionKey: env.error ?? "Herschrijven mislukt."])
        }
        return env
    }

    // MARK: - Open-Source OTA Updater

    func checkForUpdates() throws -> GSUpdateCheckResult {
        guard let raw = gs_updater_check() else {
            throw NSError(domain: "GuideSlide", code: 40, userInfo: [NSLocalizedDescriptionKey: "Update-controle mislukt."])
        }
        defer { gs_free_string(raw) }
        let env = try decodeEnvelope(String(cString: raw))
        guard env.ok, let info = env.update else {
            throw NSError(domain: "GuideSlide", code: 41, userInfo: [NSLocalizedDescriptionKey: env.error ?? "Update-controle mislukt."])
        }
        return info
    }

    func downloadAndOpenUpdate(info: GSUpdateCheckResult, onProgress: @escaping (Float, String) -> Void) throws {
        let data = try JSONEncoder().encode(info)
        let jsonStr = String(data: data, encoding: .utf8) ?? "{}"
        let box = ProgressBox(onProgress)
        let ctx = Unmanaged.passUnretained(box).toOpaque()
        let progCB: GsProgressCallback = { rawCtx, frac, msgPtr in
            guard let rawCtx else { return }
            let b = Unmanaged<ProgressBox>.fromOpaque(rawCtx).takeUnretainedValue()
            b.onProgress(frac, msgPtr.map { String(cString: $0) } ?? "")
        }
        let raw = jsonStr.withCString { gs_updater_download_and_open($0, progCB, ctx) }
        guard let ptr = raw else {
            throw NSError(domain: "GuideSlide", code: 42, userInfo: [NSLocalizedDescriptionKey: "Update downloaden mislukt."])
        }
        defer { gs_free_string(ptr) }
        let env = try decodeEnvelope(String(cString: ptr))
        if !env.ok {
            throw NSError(domain: "GuideSlide", code: 43, userInfo: [NSLocalizedDescriptionKey: env.error ?? "Update downloaden mislukt."])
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
