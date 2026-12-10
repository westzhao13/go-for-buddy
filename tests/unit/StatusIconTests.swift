import AppKit
import Foundation

enum StatusIconTests {
    static func run() {
        testStatusIconRestoresOriginalArtwork()
    }

    private static func testStatusIconRestoresOriginalArtwork() {
        for healthy in [true, false] {
            guard let image = AppDelegate.makeStatusIcon(healthy: healthy) else {
                Assert.failures.append("菜单栏图标应可生成（healthy=\(healthy)）")
                continue
            }
            Assert.isFalse(
                image.isTemplate,
                "菜单栏图标应保留原始彩色设计（healthy=\(healthy)）"
            )

            guard let coverage = alphaCoverage(of: image) else {
                Assert.failures.append("菜单栏图标应可光栅化（healthy=\(healthy)）")
                continue
            }

            let state = "healthy=\(healthy)"
            Assert.isTrue(coverage > 0.70, "菜单栏图标应覆盖原始方形设计（\(state)，覆盖率 \(coverage)）")
        }
    }

    private static func alphaCoverage(of image: NSImage) -> Double? {
        let width = 18
        let height = 18
        guard let bitmap = NSBitmapImageRep(
            bitmapDataPlanes: nil,
            pixelsWide: width,
            pixelsHigh: height,
            bitsPerSample: 8,
            samplesPerPixel: 4,
            hasAlpha: true,
            isPlanar: false,
            colorSpaceName: .deviceRGB,
            bytesPerRow: 0,
            bitsPerPixel: 0
        ), let context = NSGraphicsContext(bitmapImageRep: bitmap) else {
            return nil
        }

        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = context
        NSColor.clear.setFill()
        NSRect(x: 0, y: 0, width: width, height: height).fill()
        image.draw(in: NSRect(x: 0, y: 0, width: width, height: height))
        context.flushGraphics()
        NSGraphicsContext.restoreGraphicsState()

        var visiblePixels = 0
        for y in 0..<height {
            for x in 0..<width {
                if (bitmap.colorAt(x: x, y: y)?.alphaComponent ?? 0) > 0.01 {
                    visiblePixels += 1
                }
            }
        }
        return Double(visiblePixels) / Double(width * height)
    }
}
