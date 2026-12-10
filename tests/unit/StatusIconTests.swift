import AppKit
import Foundation

enum StatusIconTests {
    static func run() {
        testStatusIconUsesTemplateRendering()
        testStatusIconUsesTransparentGlyph()
    }

    private static func testStatusIconUsesTemplateRendering() {
        for healthy in [true, false] {
            guard let image = AppDelegate.makeStatusIcon(healthy: healthy) else {
                Assert.failures.append("菜单栏图标应可生成（healthy=\(healthy)）")
                continue
            }
            Assert.eq(
                image.isTemplate,
                true,
                "菜单栏图标应使用模板图（healthy=\(healthy)）"
            )
        }
    }

    private static func testStatusIconUsesTransparentGlyph() {
        for healthy in [true, false] {
            guard let image = AppDelegate.makeStatusIcon(healthy: healthy),
                  let coverage = alphaCoverage(of: image) else {
                Assert.failures.append("菜单栏图标应可光栅化（healthy=\(healthy)）")
                continue
            }

            let state = "healthy=\(healthy)"
            Assert.isTrue(coverage > 0.02, "菜单栏图标应有可见字形（\(state)，覆盖率 \(coverage)）")
            Assert.isTrue(coverage < 0.70, "菜单栏图标不应是整块不透明色块（\(state)，覆盖率 \(coverage)）")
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
