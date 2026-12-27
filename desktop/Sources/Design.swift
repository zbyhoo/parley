import SwiftUI

struct Card<Content: View>: View {
  let content: Content
  init(@ViewBuilder _ content: () -> Content) { self.content = content() }
  var body: some View {
    VStack(alignment: .leading, spacing: 12) { content }
      .frame(maxWidth: .infinity, alignment: .leading).padding(18)
      .background(Color.panel, in: .rect(cornerRadius: 15))
      .overlay(RoundedRectangle(cornerRadius: 15).stroke(.primary.opacity(0.085)))
  }
}
struct Page<Content: View>: View {
  let title: String, subtitle: String, content: Content
  init(_ title: String, _ subtitle: String = "", @ViewBuilder _ content: () -> Content) {
    self.title = title
    self.subtitle = subtitle
    self.content = content()
  }
  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 17) {
        VStack(alignment: .leading, spacing: 6) {
          Text(title).font(.system(size: 27, weight: .bold, design: .rounded))
            .accessibilityAddTraits(.isHeader)
          if !subtitle.isEmpty {
            Text(subtitle).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
          }
        }.padding(.bottom, 5)
        content
      }.frame(maxWidth: 860, alignment: .leading).padding(30).frame(maxWidth: .infinity)
    }
  }
}
struct Tag: View {
  var value: String, tint: Color
  init(_ value: String, _ tint: Color = .ink) {
    self.value = value
    self.tint = tint
  }
  var body: some View {
    Text(value).font(.callout.weight(.medium)).foregroundStyle(tint).padding(.horizontal, 9)
      .padding(.vertical, 4).background(tint.opacity(0.11), in: Capsule())
  }
}
struct Hint: View {
  var text: String, icon: String
  init(_ text: String, _ icon: String = "info.circle") {
    self.text = text
    self.icon = icon
  }
  var body: some View {
    Label {
      Text(text).fixedSize(horizontal: false, vertical: true)
    } icon: {
      Image(systemName: icon)
    }.foregroundStyle(.secondary).font(.callout)
  }
}
struct Primary: ButtonStyle {
  func makeBody(configuration: Configuration) -> some View {
    configuration.label.font(.headline).foregroundStyle(.white).padding(.horizontal, 16).padding(
      .vertical, 11
    )
    .background(
      Color.ocean.opacity(configuration.isPressed ? 0.75 : 1), in: .rect(cornerRadius: 10)
    )
    .contentShape(Rectangle()).modifier(Dim())
  }
  struct Dim: ViewModifier {
    @Environment(\.isEnabled) var enabled
    func body(content: Content) -> some View { content.opacity(enabled ? 1 : 0.52) }
  }
}
func dateText(_ ms: Int) -> String {
  guard ms > 0 else { return "—" }
  return Date(timeIntervalSince1970: Double(ms) / 1000).formatted(
    .dateTime.day().month(.abbreviated).year().hour().minute().second().locale(
      Locale(identifier: "pl_PL")))
}
func number(_ i: Int?) -> String {
  i?.formatted(.number.locale(Locale(identifier: "pl_PL"))) ?? "—"
}
struct Blank: View {
  let title: String, description: String, icon: String
  init(_ title: String, _ text: String, _ icon: String = "tray") {
    self.title = title
    description = text
    self.icon = icon
  }
  var body: some View {
    VStack(spacing: 10) {
      Image(systemName: icon).font(.largeTitle).foregroundStyle(Color.ink)
      Text(title).font(.title3.bold())
      Text(description).foregroundStyle(.secondary).multilineTextAlignment(.center).frame(
        maxWidth: 350)
    }.padding(28).frame(maxWidth: .infinity, maxHeight: .infinity)
  }
}
struct BodyText: View {
  var label: String, value: String
  init(_ label: String, _ value: String) {
    self.label = label
    self.value = value
  }
  var body: some View {
    if !value.isEmpty {
      VStack(alignment: .leading, spacing: 5) {
        Text(label).font(.subheadline.bold()).foregroundStyle(.secondary)
        Text(verbatim: value).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
      }
    }
  }
}
struct Editor: View {
  @Binding var text: String
  var prompt: String
  var height: CGFloat = 105
  var body: some View {
    ZStack(alignment: .topLeading) {
      if text.isEmpty {
        Text(prompt).foregroundStyle(.secondary).padding(.horizontal, 5).allowsHitTesting(false)
      }
      TextEditor(text: $text).scrollContentBackground(.hidden).accessibilityLabel(prompt)
        .autocorrectionDisabled().font(.body)
    }.padding(11).frame(height: height).background(
      .primary.opacity(0.035), in: .rect(cornerRadius: 10)
    )
    .overlay(
      RoundedRectangle(cornerRadius: 10).stroke(.secondary.opacity(0.3)).allowsHitTesting(false))
  }
}
struct Folder: View {
  var store: Store
  var body: some View {
    HStack {
      Image(systemName: "folder.fill").font(.title2).foregroundStyle(Color.ink)
      VStack(alignment: .leading, spacing: 3) {
        Text(store.folder?.lastPathComponent ?? "Folder projektu").font(.headline)
        Text(store.folder?.path ?? "Wybierz zaufany folder z materiałami do pracy.")
          .foregroundStyle(.secondary).lineLimit(2).truncationMode(.middle).textSelection(.enabled)
      }
      Spacer()
      Button(store.folder == nil ? "Wybierz folder…" : "Zmień…") { store.pick() }.controlSize(
        .large)
    }
  }
}

// Use the SwiftUI property wrapper on CLT installations without SwiftUIMacros.
typealias Local<Value> = SwiftUI.State<Value>
