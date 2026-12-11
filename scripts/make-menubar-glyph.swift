#!/usr/bin/env swift
// 从 App 图标提取品牌绿色飘带，生成菜单栏专用 glyph 源图。
// 产物：Resources/MenuBarGlyph.png（48x48；16pt 画布，可见 mark 42x42）。

import AppKit

let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
let icnsPath = root.appendingPathComponent("Resources/GoForBuddy.icns")
let outputPath = root.appendingPathComponent("Resources/MenuBarGlyph.png")

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(1)
}

func makeRep(width: Int, height: Int) -> NSBitmapImageRep? {
    NSBitmapImageRep(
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
    )
}

struct Pixel {
    var red: Double
    var green: Double
    var blue: Double
    var alpha: Double
}

func readPixel(_ rep: NSBitmapImageRep, x: Int, y: Int) -> Pixel? {
    guard let data = rep.bitmapData else { return nil }
    let base = y * rep.bytesPerRow + x * 4
    let a = Double(data[base + 3]) / 255
    guard a > 0 else { return Pixel(red: 0, green: 0, blue: 0, alpha: 0) }
    return Pixel(
        red: Double(data[base]) / 255 / a,
        green: Double(data[base + 1]) / 255 / a,
        blue: Double(data[base + 2]) / 255 / a,
        alpha: a
    )
}

func writePixel(_ rep: NSBitmapImageRep, x: Int, y: Int, pixel: Pixel) {
    guard let data = rep.bitmapData else { return }
    let base = y * rep.bytesPerRow + x * 4
    data[base] = UInt8(max(0, min(255, pixel.red * pixel.alpha * 255)))
    data[base + 1] = UInt8(max(0, min(255, pixel.green * pixel.alpha * 255)))
    data[base + 2] = UInt8(max(0, min(255, pixel.blue * pixel.alpha * 255)))
    data[base + 3] = UInt8(max(0, min(255, pixel.alpha * 255)))
}

func rasterize(_ image: NSImage, width: Int, height: Int) -> NSBitmapImageRep? {
    guard let rep = makeRep(width: width, height: height),
          let context = NSGraphicsContext(bitmapImageRep: rep) else { return nil }
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = context
    NSColor.clear.setFill()
    NSRect(x: 0, y: 0, width: width, height: height).fill()
    image.draw(in: NSRect(x: 0, y: 0, width: width, height: height))
    context.flushGraphics()
    NSGraphicsContext.restoreGraphicsState()
    return rep
}

guard let icon = NSImage(contentsOfFile: icnsPath.path) else {
    fail("无法读取 \(icnsPath.path)")
}

// 光栅化到固定色彩空间，避免直接读 icns 表示时的色彩空间差异。
let width = 128
let height = 128
guard let source = rasterize(icon, width: width, height: height) else {
    fail("无法光栅化 App 图标")
}

let brandRed = 14.0 / 255
let brandGreen = 207.0 / 255
let brandBlue = 111.0 / 255
guard let masked = makeRep(width: width, height: height) else {
    fail("无法创建中间位图")
}

var minX = width, minY = height, maxX = -1, maxY = -1
for y in 0..<height {
    for x in 0..<width {
        guard let pixel = readPixel(source, x: x, y: y), pixel.alpha > 0.01 else {
            writePixel(masked, x: x, y: y, pixel: Pixel(red: 0, green: 0, blue: 0, alpha: 0))
            continue
        }
        // 品牌花纹是绿色飘带：按绿色对红/蓝的优势做软阈值，保留抗锯齿边缘。
        let dominance = pixel.green - max(pixel.red, pixel.blue)
        let glyphAlpha = max(0, min(1, (dominance - 0.03) / 0.11))
        writePixel(
            masked,
            x: x,
            y: y,
            pixel: Pixel(red: brandRed, green: brandGreen, blue: brandBlue, alpha: glyphAlpha)
        )
        guard glyphAlpha > 0 else { continue }
        minX = min(minX, x)
        maxX = max(maxX, x)
        minY = min(minY, y)
        maxY = max(maxY, y)
    }
}

guard maxX >= minX, maxY >= minY else {
    fail("App 图标中未找到绿色品牌花纹")
}

let margin = 2
let cropWidth = maxX - minX + 1 + margin * 2
let cropHeight = maxY - minY + 1 + margin * 2
guard let cropped = makeRep(width: cropWidth, height: cropHeight) else {
    fail("无法创建裁剪位图")
}
for y in 0..<cropHeight {
    for x in 0..<cropWidth {
        guard let pixel = readPixel(masked, x: minX + x - margin, y: minY + y - margin) else { continue }
        writePixel(cropped, x: x, y: y, pixel: pixel)
    }
}

let canvas = 48.0
let glyphSize = 42.0
let croppedImage = NSImage(size: NSSize(width: cropWidth, height: cropHeight))
croppedImage.addRepresentation(cropped)
guard let output = makeRep(width: Int(canvas), height: Int(canvas)),
      let context = NSGraphicsContext(bitmapImageRep: output) else {
    fail("无法创建输出上下文")
}
// NSColor.clear 的 sourceOver 填充擦不掉已有内容，这里按字节显式清零。
for y in 0..<Int(canvas) {
    for x in 0..<Int(canvas) {
        writePixel(output, x: x, y: y, pixel: Pixel(red: 0, green: 0, blue: 0, alpha: 0))
    }
}
NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = context
let origin = (canvas - glyphSize) / 2
croppedImage.draw(in: NSRect(x: origin, y: origin, width: glyphSize, height: glyphSize))
context.flushGraphics()
NSGraphicsContext.restoreGraphicsState()

guard let png = output.representation(using: .png, properties: [:]) else {
    fail("无法编码 PNG")
}
do {
    try png.write(to: outputPath)
} catch {
    fail("写入失败：\(error.localizedDescription)")
}
print("已生成：\(outputPath.path)（48x48，可见 mark 42x42）")
