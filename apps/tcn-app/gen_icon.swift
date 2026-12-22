// 生成 tcn.app 的 iconset：swift apps/tcn-app/gen_icon.swift <out-dir>
// 几何原样取自 crates/tcn-gateway/ui/index.html 内联的 <svg class="mark" viewBox="0 -2 100 100">：
// 三角 M 50 22 L 80 72 L 20 72 Z（山）挖去圆 (68,30) r13（月缺，咬口很浅），外加圆点 (68,30) r6（月）。
// 仓库里没有 PRODUCT.md 提到的 ruoshan-mark-small.svg，所以 ≤32 px 的小尺寸版在这里自行简化：
// 整体放大、咬口保持原几何（这个尺寸下不足半像素，本来就看不见）；16 px 文件省掉圆点（只有 1.6 px，会糊成噪点）。
import AppKit

func rgb(_ hex: UInt32) -> NSColor {
    NSColor(srgbRed: CGFloat((hex >> 16) & 0xff) / 255, green: CGFloat((hex >> 8) & 0xff) / 255,
            blue: CGFloat(hex & 0xff) / 255, alpha: 1)
}

func render(px: CGFloat, small: Bool) -> Data {
    let ctx = CGContext(data: nil, width: Int(px), height: Int(px), bitsPerComponent: 8, bytesPerRow: 0,
                        space: CGColorSpace(name: CGColorSpace.sRGB)!,
                        bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    // 圆角方块，透明在外，不画阴影（macOS 自己加）
    let radius = px * 0.224
    let tile = CGPath(roundedRect: CGRect(x: 0, y: 0, width: px, height: px), cornerWidth: radius,
                      cornerHeight: radius, transform: nil)
    ctx.addPath(tile); ctx.clip()
    let gradient = CGGradient(colorsSpace: nil,
                              colors: [rgb(0xf4f4f6).cgColor, rgb(0xffffff).cgColor] as CFArray, locations: [0, 1])!
    ctx.drawLinearGradient(gradient, start: CGPoint(x: 0, y: px), end: CGPoint(x: 0, y: 0), options: [])
    ctx.saveGState()
    ctx.setStrokeColor(rgb(0xe3e3e8).cgColor)
    ctx.setLineWidth(max(1, px / 256))
    ctx.addPath(tile); ctx.strokePath()
    ctx.restoreGState()

    // viewBox 100 单位映射到方块内居中的区域；CG 坐标系 y 向上，SVG 向下，所以 y 翻转
    let span = px * (small ? 0.86 : 0.80)
    let s = span / 100
    ctx.translateBy(x: (px - span) / 2, y: (px - span) / 2)
    ctx.scaleBy(x: s, y: -s)
    ctx.translateBy(x: 0, y: -98)   // viewBox y 从 -2 到 98，总高 100；y=98 落到方块底边

    // 只在三角内部填墨，再用 even-odd 把圆挖掉；圆大半在三角外，直接 even-odd 会把三角外的部分也填上
    ctx.saveGState()
    ctx.beginPath()
    ctx.move(to: CGPoint(x: 50, y: 22)); ctx.addLine(to: CGPoint(x: 80, y: 72))
    ctx.addLine(to: CGPoint(x: 20, y: 72)); ctx.closePath()
    ctx.clip()
    ctx.setFillColor(rgb(0x1c1c21).cgColor)
    ctx.beginPath()
    ctx.addRect(CGRect(x: -100, y: -100, width: 300, height: 300))
    ctx.addEllipse(in: CGRect(x: 55, y: 17, width: 26, height: 26))
    ctx.fillPath(using: .evenOdd)
    ctx.restoreGState()   // 圆点在三角外，不能被三角的 clip 裁掉
    if px >= 32 {
        ctx.setFillColor(rgb(0x4f46e5).cgColor)
        ctx.fillEllipse(in: CGRect(x: 62, y: 24, width: 12, height: 12))
    }
    return NSBitmapImageRep(cgImage: ctx.makeImage()!).representation(using: .png, properties: [:])!
}

let args = CommandLine.arguments
guard args.count == 2 else {
    FileHandle.standardError.write("usage: swift gen_icon.swift <out-dir>\n".data(using: .utf8)!)
    exit(2)
}
let outDir = args[1]
try FileManager.default.createDirectory(atPath: outDir, withIntermediateDirectories: true)
for base in [16, 32, 128, 256, 512] {
    for scale in [1, 2] {
        let name = scale == 1 ? "icon_\(base)x\(base).png" : "icon_\(base)x\(base)@2x.png"
        try render(px: CGFloat(base * scale), small: base <= 32).write(to: URL(fileURLWithPath: "\(outDir)/\(name)"))
    }
}
