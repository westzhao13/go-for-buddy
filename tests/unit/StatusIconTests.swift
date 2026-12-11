import AppKit
import Foundation

enum StatusIconTests {
    static func run() {
        testStatusIconUsesBrandGlyph()
        testMenuBarGlyphAssetMatchesBrand()
    }

    private static func testStatusIconUsesBrandGlyph() {
        guard let image = AppDelegate.makeStatusIcon() else {
            Assert.failures.append("菜单栏图标应可生成")
            return
        }
        Assert.isFalse(image.isTemplate, "菜单栏图标应为品牌彩色 glyph")

        guard let raster = rasterize(image, size: 16) else {
            Assert.failures.append("菜单栏图标应可光栅化")
            return
        }
        let state = "coverage=\(raster.coverage)，green=\(raster.greenFraction)"
        Assert.isTrue(raster.coverage > 0.3, "菜单栏 glyph 应有足够视觉重量（\(state)）")
        Assert.isTrue(raster.coverage < 0.8, "菜单栏 glyph 不应整块填满画布（\(state)）")
        Assert.isTrue(raster.greenFraction > 0.9, "菜单栏 glyph 主体应为品牌绿（\(state)）")
        Assert.isTrue(raster.hasTransparentCorners, "菜单栏 glyph 应保留视觉边距（\(state)）")
    }

    private static func testMenuBarGlyphAssetMatchesBrand() {
        let path = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .appendingPathComponent("Resources/MenuBarGlyph.png")
        guard let image = NSImage(contentsOfFile: path.path) else {
            Assert.failures.append("MenuBarGlyph.png 应存在于 Resources")
            return
        }
        Assert.isFalse(image.isTemplate, "菜单栏资产不应标记为 template")

        guard let raster = rasterize(image, size: 48) else {
            Assert.failures.append("MenuBarGlyph.png 应可光栅化")
            return
        }
        let state = "coverage=\(raster.coverage)，green=\(raster.greenFraction)"
        Assert.isTrue(raster.coverage > 0.3, "菜单栏资产应有足够视觉重量（\(state)）")
        Assert.isTrue(raster.coverage < 0.8, "菜单栏资产不应整块填满画布（\(state)）")
        Assert.isTrue(raster.greenFraction > 0.9, "菜单栏资产主体应为品牌绿（\(state)）")
        Assert.isTrue(raster.hasTransparentCorners, "菜单栏资产应保留视觉边距（\(state)）")
    }

    private struct Raster {
        let coverage: Double
        let greenFraction: Double
        let hasTransparentCorners: Bool
    }

    private static func rasterize(_ image: NSImage, size: Int) -> Raster? {
        guard let bitmap = NSBitmapImageRep(
            bitmapDataPlanes: nil,
            pixelsWide: size,
            pixelsHigh: size,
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
        NSRect(x: 0, y: 0, width: size, height: size).fill()
        image.draw(in: NSRect(x: 0, y: 0, width: size, height: size))
        context.flushGraphics()
        NSGraphicsContext.restoreGraphicsState()

        var visiblePixels = 0
        var greenPixels = 0
        var opaquePixels = 0
        for y in 0..<size {
            for x in 0..<size {
                guard let color = bitmap.colorAt(x: x, y: y) else { return nil }
                var red: CGFloat = 0, green: CGFloat = 0, blue: CGFloat = 0, alpha: CGFloat = 0
                color.getRed(&red, green: &green, blue: &blue, alpha: &alpha)
                guard alpha > 0.01 else { continue }
                visiblePixels += 1
                guard alpha > 0.5 else { continue }
                opaquePixels += 1
                if green > red + 0.05 && green > blue + 0.05 {
                    greenPixels += 1
                }
            }
        }

        var transparentCorners = true
        for point in [(0, 0), (size - 1, 0), (0, size - 1), (size - 1, size - 1)] {
            guard let color = bitmap.colorAt(x: point.0, y: point.1) else { return nil }
            if color.alphaComponent > 0.05 {
                transparentCorners = false
            }
        }

        let total = Double(size * size)
        return Raster(
            coverage: Double(visiblePixels) / total,
            greenFraction: opaquePixels == 0 ? 0 : Double(greenPixels) / Double(opaquePixels),
            hasTransparentCorners: transparentCorners
        )
    }
}
