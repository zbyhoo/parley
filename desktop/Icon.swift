import SwiftUI

@main struct Icon {
  @MainActor static func main() throws {
    func chunk(_ kind: String, _ data: Data) -> Data {
      var n = UInt32(data.count + 8).bigEndian
      return Data(kind.utf8) + withUnsafeBytes(of: &n) { Data($0) } + data
    }
    var icons = Data()
    var kinds = ["icp4", "ic11", "icp5", "ic12", "ic07", "ic13", "ic08", "ic14", "ic09", "ic10"]
    for size in [16, 32, 128, 256, 512] {
      for scale in [1, 2] {
        let w = CGFloat(size * scale)
        let renderer = ImageRenderer(content: Mark().frame(width: w, height: w))
        guard let image = renderer.cgImage,
          let data = NSBitmapImageRep(cgImage: image).representation(using: .png, properties: [:])
        else { throw CocoaError(.fileWriteUnknown) }
        icons.append(chunk(kinds.removeFirst(), data))
        let name = "icon_\(size)x\(size)" + (scale == 1 ? "" : "@2x")
        try data.write(to: URL(fileURLWithPath: "target/Parley.iconset/\(name).png"))
      }
    }
    try chunk("icns", icons).write(
      to: URL(fileURLWithPath: "target/Parley.app/Contents/Resources/Parley.icns"))
  }
}
