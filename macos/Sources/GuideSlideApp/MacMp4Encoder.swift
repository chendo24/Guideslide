import AVFoundation
import CoreMedia
import CoreVideo
import Foundation

/// Native Apple Silicon hardware H.264 MP4 encoder powered by `AVAssetWriter` (Apple Media Engine),
/// consuming rendered RGBA frames directly from Rust's `gs_engine_render_mp4_frames`.
enum MacMp4Encoder {
    static func exportMP4(
        bridge: RustBridge,
        outputPath: String,
        quality: String,
        paceSecs: Float,
        profileId: String?,
        onProgress: @escaping (Float, String) -> Void
    ) throws {
        guard let spec = RustBridge.mp4QualitySpec(quality) else {
            throw NSError(domain: "GuideSlide", code: 100, userInfo: [NSLocalizedDescriptionKey: "Kon video-instellingen niet lezen."])
        }
        let width = Int(spec.width)
        let height = Int(spec.height)
        let fps = Int32(spec.fps)
        let bitrate = Int(spec.bitrate)

        let outURL = URL(fileURLWithPath: outputPath)
        if FileManager.default.fileExists(atPath: outURL.path) {
            try? FileManager.default.removeItem(at: outURL)
        }

        let writer = try AVAssetWriter(outputURL: outURL, fileType: .mp4)
        let videoSettings: [String: Any] = [
            AVVideoCodecKey: AVVideoCodecType.h264,
            AVVideoWidthKey: width,
            AVVideoHeightKey: height,
            AVVideoCompressionPropertiesKey: [
                AVVideoAverageBitRateKey: bitrate,
                AVVideoProfileLevelKey: AVVideoProfileLevelH264HighAutoLevel,
                AVVideoMaxKeyFrameIntervalKey: Int(fps * 2),
                AVVideoExpectedSourceFrameRateKey: Int(fps)
            ]
        ]

        let input = AVAssetWriterInput(mediaType: .video, outputSettings: videoSettings)
        input.expectsMediaDataInRealTime = false

        let pixelBufferAttrs: [String: Any] = [
            kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA,
            kCVPixelBufferWidthKey as String: width,
            kCVPixelBufferHeightKey as String: height,
            kCVPixelBufferIOSurfacePropertiesKey as String: [:]
        ]
        let adaptor = AVAssetWriterInputPixelBufferAdaptor(
            assetWriterInput: input,
            sourcePixelBufferAttributes: pixelBufferAttrs
        )

        guard writer.canAdd(input) else {
            throw NSError(domain: "GuideSlide", code: 101, userInfo: [NSLocalizedDescriptionKey: "Kon H.264 videostream niet toevoegen."])
        }
        writer.add(input)

        guard writer.startWriting() else {
            throw writer.error ?? NSError(domain: "GuideSlide", code: 102, userInfo: [NSLocalizedDescriptionKey: "Kon MP4-schrijver niet starten."])
        }
        writer.startSession(atSourceTime: .zero)

        var encodeError: Error?
        onProgress(0.02, "Apple Media Engine H.264 encoder starten (\(width)×\(height) @ \(fps)fps)…")

        try bridge.renderMp4Frames(
            quality: quality,
            paceSecs: paceSecs,
            profileId: profileId,
            onFrame: { rgbaPtr, frameW, frameH, frameIdx, _ in
                if writer.status == .failed {
                    encodeError = writer.error
                    return false
                }
                while !input.isReadyForMoreMediaData {
                    Thread.sleep(forTimeInterval: 0.002)
                    if writer.status == .failed {
                        encodeError = writer.error
                        return false
                    }
                }
                guard let pool = adaptor.pixelBufferPool else { return false }
                var maybePB: CVPixelBuffer?
                let status = CVPixelBufferPoolCreatePixelBuffer(kCFAllocatorDefault, pool, &maybePB)
                guard status == kCVReturnSuccess, let pb = maybePB else { return false }

                CVPixelBufferLockBaseAddress(pb, [])
                defer { CVPixelBufferUnlockBaseAddress(pb, []) }

                guard let dstBase = CVPixelBufferGetBaseAddress(pb) else { return false }
                let dstStride = CVPixelBufferGetBytesPerRow(pb)
                let srcStride = Int(frameW) * 4
                let copyW = min(Int(frameW), width)
                let copyH = min(Int(frameH), height)

                // Fast RGBA -> BGRA row conversion directly into IOSurface-backed CVPixelBuffer
                for y in 0..<copyH {
                    let srcRow = rgbaPtr.advanced(by: y * srcStride)
                    let dstRow = dstBase.advanced(by: y * dstStride).assumingMemoryBound(to: UInt8.self)
                    var x = 0
                    while x < copyW {
                        let o = x * 4
                        dstRow[o]     = srcRow[o + 2] // B
                        dstRow[o + 1] = srcRow[o + 1] // G
                        dstRow[o + 2] = srcRow[o]     // R
                        dstRow[o + 3] = 255           // A
                        x += 1
                    }
                }

                let pts = CMTime(value: CMTimeValue(frameIdx), timescale: CMTimeScale(fps))
                if !adaptor.append(pb, withPresentationTime: pts) {
                    encodeError = writer.error
                    return false
                }
                return true
            },
            onProgress: onProgress
        )

        if let err = encodeError {
            writer.cancelWriting()
            throw err
        }

        input.markAsFinished()
        let sema = DispatchSemaphore(value: 0)
        writer.finishWriting {
            sema.signal()
        }
        sema.wait()

        if writer.status != .completed {
            throw writer.error ?? NSError(domain: "GuideSlide", code: 103, userInfo: [NSLocalizedDescriptionKey: "MP4 opslaan mislukt."])
        }
        onProgress(1.0, "MP4-video opgeslagen!")
    }
}
