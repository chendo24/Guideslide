import CoreGraphics
import Foundation
import ImageIO
import Vision

/// Native macOS screenshot analyzer running on the Apple Neural Engine via `Vision.framework`.
/// Produces the exact `GSScreenshotAnalysis` JSON consumed by Rust's shared AI rewrite pipeline.
enum MacVisionOCR {
    static func analyzeSteps(
        _ steps: [GSStepPathInfo],
        onlyStepId: String? = nil,
        onProgress: @escaping (Float, String) -> Void
    ) -> [GSScreenshotAnalysis] {
        var results = Array(repeating: GSScreenshotAnalysis(), count: steps.count)
        let targetIndices: [Int]
        if let sid = onlyStepId, let idx = steps.firstIndex(where: { $0.step_id == sid }) {
            targetIndices = idx + 1 < steps.count ? [idx, idx + 1] : [idx]
        } else {
            targetIndices = Array(steps.indices)
        }

        let total = max(1, targetIndices.count)
        for (done, idx) in targetIndices.enumerated() {
            let info = steps[idx]
            onProgress(Float(done) / Float(total) * 0.14, "Apple Vision OCR · Dia \(idx + 1)/\(steps.count)…")
            guard let path = info.path, !path.isEmpty else { continue }
            results[idx] = analyzeSingleImage(path: path, info: info)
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

        var lines: [(text: String, rectTopLeft: CGRect)] = []
        let request = VNRecognizeTextRequest { req, _ in
            guard let observations = req.results as? [VNRecognizedTextObservation] else { return }
            for obs in observations {
                guard let best = obs.topCandidates(1).first else { continue }
                let clean = best.string.trimmingCharacters(in: .whitespacesAndNewlines)
                guard !clean.isEmpty else { continue }
                // Convert Vision bottom-left normalized coords -> GuideSlide top-left normalized coords
                let b = obs.boundingBox
                let topLeft = CGRect(
                    x: b.minX,
                    y: max(0.0, 1.0 - b.maxY),
                    width: b.width,
                    height: b.height
                )
                lines.append((clean, topLeft))
            }
        }
        request.recognitionLevel = .accurate
        request.usesLanguageCorrection = true
        request.automaticallyDetectsLanguage = true

        let handler = VNImageRequestHandler(cgImage: cgImage, options: [:])
        try? handler.perform([request])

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

            for item in lines {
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
                    let cx = item.rectTopLeft.midX
                    let cy = item.rectTopLeft.midY
                    let dx = cx - pt.x
                    let dy = (cy - pt.y) * 1.4
                    let dist = sqrt(dx * dx + dy * dy)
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

            // Nearby context snippets (up to 6 closest lines)
            var scoredNearby: [(text: String, dist: CGFloat)] = []
            for item in lines {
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
        let headings = lines
            .filter { $0.rectTopLeft.minY < 0.22 && $0.text.count >= 3 && $0.text.count <= 72 }
            .sorted { $0.rectTopLeft.minY < $1.rectTopLeft.minY }
            .prefix(4)
            .map { $0.text }
        analysis.screen_headings = Array(headings)

        // 3. Check if typed_text appears on screen
        if let typed = info.typed_text?.trimmingCharacters(in: .whitespacesAndNewlines), !typed.isEmpty {
            let combined = lines.map(\.text).joined(separator: " ").lowercased()
            analysis.typed_text_visible = combined.contains(typed.lowercased())
        }

        // 4. Privacy hint detection (IBAN or email address visible on screenshot)
        let fullText = lines.map(\.text).joined(separator: " ")
        if let hint = detectPrivacyHint(in: fullText) {
            analysis.privacy_hint = hint
            analysis.warning_note = hint
        }

        return analysis
    }

    private static func detectPrivacyHint(in text: String) -> String? {
        if let ibanRegex = try? NSRegularExpression(pattern: "\\b[A-Z]{2}\\d{2}\\s?[A-Z0-9]{4}\\s?\\d{4}\\s?\\d{4}\\s?\\d{0,4}\\b"),
           ibanRegex.firstMatch(in: text, range: NSRange(text.startIndex..., in: text)) != nil {
            return "Mogelijk IBAN-rekeningnummer zichtbaar op de foto — overweeg dit te vervagen."
        }
        if let emailRegex = try? NSRegularExpression(pattern: "[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\\.[A-Za-z]{2,}"),
           emailRegex.firstMatch(in: text, range: NSRange(text.startIndex..., in: text)) != nil {
            return "E-mailadres zichtbaar op de foto — controleer of je dit wilt vervagen."
        }
        return nil
    }
}
