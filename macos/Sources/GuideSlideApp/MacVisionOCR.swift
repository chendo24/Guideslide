import CoreGraphics
import Foundation
import ImageIO
import Vision

/// Native macOS screenshot analyzer producing the EXACT 14-field `GSScreenshotAnalysis`
/// matching Rust's `local_ocr::ScreenshotAnalysis`.
/// - Skips already-blurred privacy boxes (`blur_rects`)
/// - Checks cancellation between steps
/// - Wraps each image in `autoreleasepool` for minimal peak memory
enum MacVisionOCR {
    static func analyzeSteps(
        _ steps: [GSStepPathInfo],
        onlyStepId: String? = nil,
        isCancelled: @escaping () -> Bool = { false },
        onProgress: @escaping (Float, String) -> Void
    ) -> [GSScreenshotAnalysis] {
        var results = Array(repeating: GSScreenshotAnalysis(), count: steps.count)
        let targetIndices: [Int]
        if let sid = onlyStepId, let idx = steps.firstIndex(where: { $0.step_id == sid }) {
            targetIndices = idx + 1 < steps.count ? [idx, idx + 1] : [idx]
        } else {
            targetIndices = Array(steps.indices)
        }

        let total = Swift.max(1, targetIndices.count)
        for (done, idx) in targetIndices.enumerated() {
            if isCancelled() { break }
            let info = steps[idx]
            onProgress(Float(done) / Float(total) * 0.14, "Foto \(done + 1) van \(total) controleren…")
            guard let path = info.path, !path.isEmpty else { continue }
            autoreleasepool {
                results[idx] = analyzeSingleImage(path: path, info: info)
            }
        }
        return results
    }

    private static func analyzeSingleImage(path: String, info: GSStepPathInfo) -> GSScreenshotAnalysis {
        var analysis = GSScreenshotAnalysis()
        let url = URL(fileURLWithPath: path)
        guard let source = CGImageSourceCreateWithURL(url as CFURL, nil),
              let cgImage = CGImageSourceCreateImageAtIndex(source, 0, nil) else {
            return analysis
        }
        analysis.photo_checked = true

        let blurRects: [CGRect] = (info.blur_rects ?? []).map {
            CGRect(x: CGFloat($0.x), y: CGFloat($0.y), width: CGFloat($0.w), height: CGFloat($0.h))
        }

        var lines: [(text: String, rectTopLeft: CGRect, isBlurred: Bool)] = []
        var visionSucceeded = false
        let request = VNRecognizeTextRequest { req, err in
            guard err == nil, let observations = req.results as? [VNRecognizedTextObservation] else { return }
            visionSucceeded = true
            for obs in observations {
                guard let best = obs.topCandidates(1).first else { continue }
                let clean = best.string.trimmingCharacters(in: .whitespacesAndNewlines)
                guard !clean.isEmpty else { continue }
                let b = obs.boundingBox
                let topLeft = CGRect(
                    x: b.minX,
                    y: Swift.max(0.0, 1.0 - b.maxY),
                    width: b.width,
                    height: b.height
                )
                let center = CGPoint(x: topLeft.midX, y: topLeft.midY)
                let blurred = blurRects.contains(where: { $0.contains(center) })
                lines.append((clean, topLeft, blurred))
            }
        }
        request.recognitionLevel = .accurate
        request.usesLanguageCorrection = true
        request.automaticallyDetectsLanguage = true

        let handler = VNImageRequestHandler(cgImage: cgImage, options: [:])
        try? handler.perform([request])
        analysis.ocr_available = visionSucceeded

        let visibleLines = lines.filter { !$0.isBlurred }

        // 1. Focus label near click_pos or element_rect
        let focusPt: CGPoint?
        if let click = info.click_pos, click.count == 2 {
            focusPt = CGPoint(x: CGFloat(click[0]), y: CGFloat(click[1]))
        } else if let er = info.element_rect {
            focusPt = CGPoint(x: CGFloat(er.x + er.w * 0.5), y: CGFloat(er.y + er.h * 0.5))
        } else {
            focusPt = nil
        }

        if let pt = focusPt {
            var bestText: String?
            var bestDist: CGFloat = .greatestFiniteMagnitude
            var exactHit = false

            for item in visibleLines {
                let padded = item.rectTopLeft.insetBy(dx: -0.012, dy: -0.012)
                if padded.contains(pt) {
                    if !exactHit || item.text.count < (bestText?.count ?? 999) {
                        bestText = item.text
                        bestDist = 0
                        exactHit = true
                    }
                    continue
                }
                if !exactHit {
                    let dx = item.rectTopLeft.midX - pt.x
                    let dy = (item.rectTopLeft.midY - pt.y) * 1.4
                    let dist = hypot(dx, dy)
                    if dist < bestDist && dist < 0.14 {
                        bestDist = dist
                        bestText = item.text
                    }
                }
            }

            if let label = bestText {
                analysis.clicked_label = String(label.prefix(72))
                analysis.clicked_label_exact = exactHit
            }

            // Detect form field label above or left of a TypeText input box
            if info.kind == "TypeText", let er = info.element_rect {
                let box = CGRect(x: CGFloat(er.x), y: CGFloat(er.y), width: CGFloat(er.w), height: CGFloat(er.h))
                let fieldLabel = visibleLines.first { item in
                    let r = item.rectTopLeft
                    let above = r.maxY <= box.minY + 0.008 && (box.minY - r.maxY) < 0.05 && abs(r.minX - box.minX) < 0.12
                    let left = r.maxX <= box.minX + 0.01 && (box.minX - r.maxX) < 0.16 && abs(r.midY - box.midY) < 0.03
                    return (above || left) && item.text.count >= 2 && item.text.count <= 42
                }
                if let fl = fieldLabel {
                    analysis.input_field_label = fl.text
                }
            }

            var scoredNearby: [(text: String, dist: CGFloat)] = []
            for item in visibleLines {
                let dx = item.rectTopLeft.midX - pt.x
                let dy = item.rectTopLeft.midY - pt.y
                let dist = hypot(dx, dy)
                if dist < 0.28 {
                    scoredNearby.append((item.text, dist))
                }
            }
            scoredNearby.sort { $0.dist < $1.dist }
            analysis.context_snippets = scoredNearby.prefix(6).map { String($0.text.prefix(84)) }
        }

        // 2. Top-of-screen headings
        let headings = visibleLines
            .filter { $0.rectTopLeft.minY < 0.22 && $0.text.count >= 3 && $0.text.count <= 72 }
            .sorted { $0.rectTopLeft.minY < $1.rectTopLeft.minY }
            .prefix(4)
            .map { $0.text }
        analysis.screen_headings = Array(headings)

        // 3. Check if typed_text appears on screen
        if let typed = info.typed_text?.trimmingCharacters(in: .whitespacesAndNewlines), !typed.isEmpty {
            let combined = visibleLines.map(\.text).joined(separator: " ").lowercased()
            analysis.typed_text_visible = combined.contains(typed.lowercased())
        }

        // 4. Privacy detection on UNBLURRED text only (exact Rust `sensitive_hits` + `check_warning`!)
        let unblurredFullText = visibleLines.map(\.text).joined(separator: " ")
        var hits: [String] = []
        if matchesRegex("\\b[A-Z]{2}\\d{2}\\s?[A-Z0-9]{4}\\s?\\d{4}\\s?\\d{4}\\s?\\d{0,4}\\b", in: unblurredFullText) {
            hits.append("IBAN-rekeningnummer")
        }
        if matchesRegex("[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\\.[A-Za-z]{2,}", in: unblurredFullText) {
            hits.append("e-mailadres")
        }
        if !hits.isEmpty {
            analysis.sensitive_hits = hits
            analysis.check_warning = "Privacy-tip: op deze foto staat mogelijk een \(hits.joined(separator: " en ")) — gebruik Vervaag om dit af te schermen."
            analysis.should_flag = false
        }

        return analysis
    }

    private static func matchesRegex(_ pattern: String, in text: String) -> Bool {
        guard let regex = try? NSRegularExpression(pattern: pattern) else { return false }
        return regex.firstMatch(in: text, range: NSRange(text.startIndex..., in: text)) != nil
    }
}
