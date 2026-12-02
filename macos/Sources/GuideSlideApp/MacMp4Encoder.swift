import Accelerate
import AVFoundation
import CoreMedia
import CoreVideo
import Foundation

/// High-speed macOS hardware video encoder powered by `AVAssetWriter` + Apple Accelerate `vImage`
/// SIMD channel permutation (RGBA -> BGRA), supporting instant cancellation and clean cleanup.
enum MacMp4Encoder {
    static func exportMP4(
        bridge: RustBridge,
        outputPath: String,
        quality: String,
        paceSecs: Float,
        profileId: String?,
        isCancelled: @escaping () -> Bool = { false },
        onProgress: @escaping (Float, String) -> Void
    ) throws {
        guard let spec = RustBridge.mp4QualitySpec(quality) else {
            throw NSError(domain: "GuideSlide", code: 100, userInfo: [NSLocalizedDescriptionKey: "Kon video-instellingen niet laden."])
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
            throw NSError(domain: "GuideSlide", code: 101, userInfo: [NSLocalizedDescriptionKey: "Kon de video niet voorbereiden."])
        }
        writer.add(input)

        guard writer.startWriting() else {
            throw writer.error ?? NSError(domain: "GuideSlide", code: 102, userInfo: [NSLocalizedDescriptionKey: "Kon het videobestand niet openen."])
        }
        writer.startSession(atSourceTime: .zero)

        var encodeError: Error?
        var wasCancelled = false
        let permuteMap: [UInt8] = [2, 1, 0, 3] // RGBA -> BGRA
        onProgress(0.02, "Video voorbereiden…")

        do {
            try bridge.renderMp4Frames(
                quality: quality,
                paceSecs: paceSecs,
                profileId: profileId,
                onFrame: { rgbaPtr, frameW, frameH, frameIdx, _ in
                    if isCancelled() {
                        wasCancelled = true
                        return false
                    }
                    if writer.status != .writing {
                        encodeError = writer.error ?? NSError(domain: "GuideSlide", code: 104, userInfo: [NSLocalizedDescriptionKey: "Video-opslag onderbroken."])
                        return false
                    }
                    while !input.isReadyForMoreMediaData {
                        if isCancelled() {
                            wasCancelled = true
                            return false
                        }
                        if writer.status != .writing {
                            encodeError = writer.error ?? NSError(domain: "GuideSlide", code: 105, userInfo: [NSLocalizedDescriptionKey: "Video-opslag onderbroken."])
                            return false
                        }
                        Thread.sleep(forTimeInterval: 0.002)
                    }
                    guard let pool = adaptor.pixelBufferPool else {
                        encodeError = NSError(domain: "GuideSlide", code: 106, userInfo: [NSLocalizedDescriptionKey: "Onvoldoende videogeheugen beschikbaar."])
                        return false
                    }
                    var maybePB: CVPixelBuffer?
                    let status = CVPixelBufferPoolCreatePixelBuffer(kCFAllocatorDefault, pool, &maybePB)
                    guard status == kCVReturnSuccess, let pb = maybePB else {
                        encodeError = NSError(domain: "GuideSlide", code: 107, userInfo: [NSLocalizedDescriptionKey: "Kon videoframe niet aanmaken."])
                        return false
                    }

                    CVPixelBufferLockBaseAddress(pb, [])
                    defer { CVPixelBufferUnlockBaseAddress(pb, []) }

                    guard let dstBase = CVPixelBufferGetBaseAddress(pb) else {
                        encodeError = NSError(domain: "GuideSlide", code: 108, userInfo: [NSLocalizedDescriptionKey: "Kon videoframe niet vullen."])
                        return false
                    }

                    let copyW = Swift.min(Int(frameW), width)
                    let copyH = Swift.min(Int(frameH), height)
                    var srcBuf = vImage_Buffer(
                        data: UnsafeMutableRawPointer(mutating: rgbaPtr),
                        height: vImagePixelCount(copyH),
                        width: vImagePixelCount(copyW),
                        rowBytes: Int(frameW) * 4
                    )
                    var dstBuf = vImage_Buffer(
                        data: dstBase,
                        height: vImagePixelCount(copyH),
                        width: vImagePixelCount(copyW),
                        rowBytes: CVPixelBufferGetBytesPerRow(pb)
                    )
                    // Apple Accelerate SIMD vectorized channel permute (~10x faster than scalar loop!)
                    vImagePermuteChannels_ARGB8888(&srcBuf, &dstBuf, permuteMap, vImage_Flags(kvImageNoFlags))

                    let pts = CMTime(value: CMTimeValue(frameIdx), timescale: CMTimeScale(fps))
                    if !adaptor.append(pb, withPresentationTime: pts) {
                        encodeError = writer.error ?? NSError(domain: "GuideSlide", code: 109, userInfo: [NSLocalizedDescriptionKey: "Kon videoframe niet schrijven."])
                        return false
                    }
                    return true
                },
                onProgress: onProgress
            )
        } catch {
            writer.cancelWriting()
            try? FileManager.default.removeItem(at: outURL)
            if wasCancelled {
                throw NSError(domain: "GuideSlide", code: 110, userInfo: [NSLocalizedDescriptionKey: "__GUIDESLIDE_CANCELLED__"])
            }
            throw encodeError ?? error
        }

        if wasCancelled {
            writer.cancelWriting()
            try? FileManager.default.removeItem(at: outURL)
            throw NSError(domain: "GuideSlide", code: 110, userInfo: [NSLocalizedDescriptionKey: "__GUIDESLIDE_CANCELLED__"])
        }
        if let err = encodeError {
            writer.cancelWriting()
            try? FileManager.default.removeItem(at: outURL)
            throw err
        }

        input.markAsFinished()
        let sema = DispatchSemaphore(value: 0)
        writer.finishWriting {
            sema.signal()
        }
        sema.wait()

        if writer.status != .completed {
            try? FileManager.default.removeItem(at: outURL)
            throw writer.error ?? NSError(domain: "GuideSlide", code: 103, userInfo: [NSLocalizedDescriptionKey: "Video opslaan is mislukt."])
        }
        onProgress(1.0, "Video opgeslagen!")
    }
}
