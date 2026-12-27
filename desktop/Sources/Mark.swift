import SwiftUI

extension Color {
  static let ink = Color(
    nsColor: NSColor(name: nil) { appearance in
      appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
        ? NSColor(red: 0.39, green: 0.86, blue: 0.80, alpha: 1)
        : NSColor(red: 0, green: 0.39, blue: 0.40, alpha: 1)
    })
  static let ocean = Color(red: 0.04, green: 0.39, blue: 0.40)
  static let panel = Color(nsColor: .controlBackgroundColor)
  static let canvas = Color(nsColor: .windowBackgroundColor)
}
struct Mark: View {
  var body: some View {
    Canvas { ctx, size in
      let unit = size.width / 100
      ctx.scaleBy(x: unit, y: unit)
      ctx.fill(
        Path(roundedRect: CGRect(x: 4, y: 4, width: 92, height: 92), cornerRadius: 22),
        with: .linearGradient(
          Gradient(colors: [
            Color(red: 0.08, green: 0.56, blue: 0.55), Color(red: 0.03, green: 0.17, blue: 0.26),
          ]), startPoint: .zero, endPoint: CGPoint(x: 90, y: 100)))
      var a = Path(roundedRect: CGRect(x: 20, y: 24, width: 49, height: 37), cornerRadius: 13)
      a.move(to: CGPoint(x: 27, y: 55))
      a.addLine(to: CGPoint(x: 27, y: 72))
      a.addLine(to: CGPoint(x: 46, y: 55))
      ctx.fill(a, with: .color(.white), style: FillStyle(eoFill: false))
      var b = Path(roundedRect: CGRect(x: 42, y: 43, width: 38, height: 27), cornerRadius: 11)
      b.move(to: CGPoint(x: 58, y: 66))
      b.addLine(to: CGPoint(x: 73, y: 78))
      b.addLine(to: CGPoint(x: 73, y: 66))
      ctx.fill(b, with: .color(Color(red: 0.44, green: 0.96, blue: 0.79)))
      ctx.stroke(
        Path(roundedRect: CGRect(x: 31, y: 35, width: 24, height: 2), cornerRadius: 1),
        with: .color(.ocean), lineWidth: 2)
    }.aspectRatio(1, contentMode: .fit).accessibilityHidden(true)
  }
}
