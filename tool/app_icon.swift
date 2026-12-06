// pakon-invert app icon: a strip of 35 mm film on a light box, cut by one diagonal.
// Left of the cut it is a colour negative (orange base, inverted scene); right of it the same scene positive.
// Usage: swift tool/app_icon.swift icon.png, then sips -z N N into macos/Runner/Assets.xcassets/AppIcon.appiconset
import AppKit
import CoreGraphics

let S: CGFloat = 1024
let cs = CGColorSpace(name: CGColorSpace.sRGB)!
let ctx = CGContext(data: nil, width: Int(S), height: Int(S), bitsPerComponent: 8, bytesPerRow: 0, space: cs,
                    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!

func rgb(_ r: CGFloat, _ g: CGFloat, _ b: CGFloat, _ a: CGFloat = 1) -> CGColor {
  CGColor(colorSpace: cs, components: [r, g, b, a])!
}
func parts(_ h: UInt32) -> (CGFloat, CGFloat, CGFloat) {
  (CGFloat((h >> 16) & 255) / 255, CGFloat((h >> 8) & 255) / 255, CGFloat(h & 255) / 255)
}
func pos(_ h: UInt32) -> CGColor { let (r, g, b) = parts(h); return rgb(r, g, b) }
/// The negative of a colour: inverted, seen through the orange mask of the film base.
func neg(_ h: UInt32) -> CGColor {
  let (r, g, b) = parts(h)
  let m: (CGFloat, CGFloat, CGFloat) = (1.0, 0.64, 0.40)
  return rgb((0.22 + 0.78 * (1 - r)) * m.0, (0.22 + 0.78 * (1 - g)) * m.1, (0.22 + 0.78 * (1 - b)) * m.2)
}
func gradient(_ c: [CGColor]) -> CGGradient {
  CGGradient(colorsSpace: cs, colors: c as CFArray, locations: nil)!
}

// ---- the body: a dark squircle with a light box glow
let body = CGRect(x: 100, y: 100, width: 824, height: 824)
let bodyPath = CGPath(roundedRect: body, cornerWidth: 186, cornerHeight: 186, transform: nil)

ctx.saveGState()
ctx.setShadow(offset: CGSize(width: 0, height: -10), blur: 28, color: rgb(0, 0, 0, 0.45))
ctx.addPath(bodyPath)
ctx.setFillColor(rgb(0.08, 0.08, 0.09))
ctx.fillPath()
ctx.restoreGState()

ctx.saveGState()
ctx.addPath(bodyPath)
ctx.clip()
ctx.drawLinearGradient(gradient([pos(0x2a2a30), pos(0x0c0c0e)]), start: CGPoint(x: 0, y: body.maxY),
                       end: CGPoint(x: 0, y: body.minY), options: [])
// the light box under the film
ctx.drawRadialGradient(gradient([rgb(1, 0.96, 0.88, 0.30), rgb(1, 0.96, 0.88, 0)]),
                       startCenter: CGPoint(x: 512, y: 520), startRadius: 0,
                       endCenter: CGPoint(x: 512, y: 520), endRadius: 470, options: [])

// ---- the strip, tilted, running off both sides
let tilt: CGFloat = 9 * .pi / 180
ctx.translateBy(x: 512, y: 512)
ctx.rotate(by: tilt)

let stripH: CGFloat = 430
let strip = CGRect(x: -760, y: -stripH / 2, width: 1520, height: stripH)
let frameH: CGFloat = 300, frameW: CGFloat = 450, gap: CGFloat = 34
let holeW: CGFloat = 30, holeH: CGFloat = 38, pitch: CGFloat = 60
let holeY = (stripH / 2 + frameH / 2) / 2  // centre of the margin

func frames() -> [CGRect] {
  (-2...2).map { i in
    CGRect(x: CGFloat(i) * (frameW + gap) - frameW / 2, y: -frameH / 2, width: frameW, height: frameH)
  }
}
func stripPath() -> CGPath {
  let p = CGMutablePath()
  p.addRect(strip)
  var x = -pitch * 13 + pitch / 2
  while x < strip.maxX {
    for y in [holeY, -holeY] {
      p.addPath(CGPath(roundedRect: CGRect(x: x - holeW / 2, y: y - holeH / 2, width: holeW, height: holeH),
                       cornerWidth: 7, cornerHeight: 7, transform: nil))
    }
    x += pitch
  }
  return p
}

/// One frame's picture: sky, sun, two hills, in the given colours.
func scene(_ f: CGRect, _ c: (UInt32) -> CGColor) {
  ctx.saveGState()
  ctx.addPath(CGPath(roundedRect: f, cornerWidth: 8, cornerHeight: 8, transform: nil))
  ctx.clip()
  ctx.drawLinearGradient(gradient([c(0x3d8fe0), c(0x9fd2fb), c(0xe3f3ff)]), start: CGPoint(x: 0, y: f.maxY),
                         end: CGPoint(x: 0, y: f.minY + f.height * 0.35), options: [.drawsAfterEndLocation])
  // the sun
  let sun = CGPoint(x: f.minX + f.width * 0.53, y: f.minY + f.height * 0.64)
  let r = f.height * 0.17
  ctx.addEllipse(in: CGRect(x: sun.x - r, y: sun.y - r, width: 2 * r, height: 2 * r))
  ctx.setFillColor(c(0xffcf3a))
  ctx.fillPath()
  // the far hill
  let far = CGMutablePath()
  far.move(to: CGPoint(x: f.minX, y: f.minY + f.height * 0.40))
  far.addCurve(to: CGPoint(x: f.maxX, y: f.minY + f.height * 0.44),
               control1: CGPoint(x: f.minX + f.width * 0.30, y: f.minY + f.height * 0.72),
               control2: CGPoint(x: f.minX + f.width * 0.62, y: f.minY + f.height * 0.22))
  far.addLine(to: CGPoint(x: f.maxX, y: f.minY))
  far.addLine(to: CGPoint(x: f.minX, y: f.minY))
  far.closeSubpath()
  ctx.addPath(far)
  ctx.setFillColor(c(0x5cb270))
  ctx.fillPath()
  // the near hill
  let near = CGMutablePath()
  near.move(to: CGPoint(x: f.minX, y: f.minY + f.height * 0.14))
  near.addCurve(to: CGPoint(x: f.maxX, y: f.minY + f.height * 0.34),
                control1: CGPoint(x: f.minX + f.width * 0.40, y: f.minY + f.height * 0.10),
                control2: CGPoint(x: f.minX + f.width * 0.70, y: f.minY + f.height * 0.42))
  near.addLine(to: CGPoint(x: f.maxX, y: f.minY))
  near.addLine(to: CGPoint(x: f.minX, y: f.minY))
  near.closeSubpath()
  ctx.addPath(near)
  ctx.setFillColor(c(0x2b7a43))
  ctx.fillPath()
  ctx.restoreGState()
}

// the cut: a line through the middle frame, a little off vertical
let cutTop = CGPoint(x: 70, y: stripH / 2), cutBottom = CGPoint(x: -70, y: -stripH / 2)
func half(left: Bool) -> CGPath {
  let p = CGMutablePath()
  let far: CGFloat = left ? -2000 : 2000
  p.move(to: CGPoint(x: cutTop.x + (cutTop.x - cutBottom.x) * 0.2, y: cutTop.y + stripH * 0.2))
  p.addLine(to: CGPoint(x: cutBottom.x - (cutTop.x - cutBottom.x) * 0.2, y: cutBottom.y - stripH * 0.2))
  p.addLine(to: CGPoint(x: far, y: -2000))
  p.addLine(to: CGPoint(x: far, y: 2000))
  p.closeSubpath()
  return p
}

// the strip's shadow on the light box
ctx.saveGState()
ctx.setShadow(offset: CGSize(width: 0, height: -14), blur: 34, color: rgb(0, 0, 0, 0.55))
ctx.addPath(stripPath())
ctx.setFillColor(rgb(0, 0, 0))
ctx.fillPath(using: .evenOdd)
ctx.restoreGState()

for left in [true, false] {
  ctx.saveGState()
  ctx.addPath(half(left: left))
  ctx.clip()
  // the base: orange negative film, black slide film
  ctx.saveGState()
  ctx.addPath(stripPath())
  ctx.clip(using: .evenOdd)
  let base = left ? [pos(0xd7843f), pos(0xa9561f)] : [pos(0x1d1d20), pos(0x0a0a0b)]
  ctx.drawLinearGradient(gradient(base), start: CGPoint(x: 0, y: strip.maxY), end: CGPoint(x: 0, y: strip.minY), options: [])
  ctx.restoreGState()
  for f in frames() { scene(f, left ? neg : pos) }
  ctx.restoreGState()
}

// the cut itself: a thin bright line with a glow
ctx.saveGState()
ctx.addRect(strip)
ctx.clip()
ctx.setShadow(offset: .zero, blur: 18, color: rgb(1, 0.95, 0.85, 0.9))
ctx.setStrokeColor(rgb(1, 0.98, 0.94))
ctx.setLineWidth(7)
ctx.setLineCap(.round)
ctx.move(to: cutTop)
ctx.addLine(to: cutBottom)
ctx.strokePath()
ctx.restoreGState()

ctx.restoreGState()

// a faint rim on the body
ctx.addPath(CGPath(roundedRect: body.insetBy(dx: 1.5, dy: 1.5), cornerWidth: 185, cornerHeight: 185, transform: nil))
ctx.setStrokeColor(rgb(1, 1, 1, 0.10))
ctx.setLineWidth(3)
ctx.strokePath()

let img = ctx.makeImage()!
let rep = NSBitmapImageRep(cgImage: img)
try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: CommandLine.arguments[1]))
