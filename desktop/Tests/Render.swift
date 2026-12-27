import AppKit
import SwiftUI

@MainActor func render(_ sample: Snapshot) throws {
  _ = NSApplication.shared
  NSApp.setActivationPolicy(.prohibited)
  let target = Client.home.deletingLastPathComponent().appendingPathComponent("render")
  let store = Store()
  store.checking = false
  store.online = true
  store.version = "parley 0.17.0"
  store.folder = URL(fileURLWithPath: "/Projekty/Przewodnik")
  store.host = "codex"
  store.model = "model-redakcyjny"
  store.providers = [
    Provider(
      id: "codex", installed: true, coordinator: true, models: ["model-redakcyjny"],
      efforts: ["low", "high"], source: "Katalog lokalny", preferred: "")
  ]
  store.draft =
    "Sprawdź, czy przewodnik po mieście jest zrozumiały. Wypisz trzy propozycje poprawek. Nie zmieniaj plików."
  let chat = Conversation("Codex", store.folder!, store.draft)
  chat.screen = "Prowadzący\n\n  Wybierz sposób pracy\n  ▸ Tylko przegląd\n    Zakończ"
  store.conversations = [chat]
  store.conversation = chat.id
  var people = sample.people
  var parent = people.first { $0.name == "Ada" }!
  parent.id = "parent"
  parent.name = "Jan"
  parent.role = "Przegląd"
  parent.parent = nil
  parent.state = "w toku"
  parent.action = "odczyt pliku"
  people.insert(parent, at: 0)
  var rows = [Session]()
  for (i, title) in ["Przewodnik", "Katalog wystawy", "Witryna", "Przegląd umów", "Oferta"]
    .enumerated()
  {
    var row = sample.rows[0]
    row.project = title
    row.session = "D0A7F2B51\(i)"
    row.count = 2
    row.live = i < 2
    row.status = ["active", "needs_decision", "done", "queued", "done"][i]
    row.queue = i == 3
    rows.append(row)
  }
  let size = NSSize(width: 1190, height: 820)
  for (area, dark, name) in [
    (Area.start, false, "pierwsze-kroki"), (.start, false, "start"), (.new, false, "nowe"),
    (.history, false, "historia"),
    (.history, true, "historia-ciemna"), (.chat, true, "rozmowa"), (.queue, false, "kolejka"),
    (.service, false, "usluga"), (.service, true, "reguly"), (.new, true, "zaawansowane"),
    (.chat, false, "odpowiedz"), (.chat, true, "zaufanie"),
    (.schedule, false, "harmonogram"), (.help, true, "pomoc"),
  ] {
    try autoreleasepool {
      store.navigate(area)
      store.online = name != "reguly"
      store.startLoaded = true
      store.simple = name != "zaawansowane"
      if name == "odpowiedz" {
        chat.running = false
        chat.draft = ""
        chat.simple = Dialogue(
          question: Question(host: "codex", model: "model-redakcyjny"),
          turns: [
            Exchange(
              prompt: store.draft,
              answer:
                "1. Dodaj czas przejścia dla każdej trasy.\n2. Podaj godziny otwarcia muzeum.\n3. Zaznacz wejścia bez schodów."
            )
          ])
      }
      if name == "zaufanie" {
        store.providers.append(
          Provider(
            id: "claude", installed: true, coordinator: true, models: [], efforts: [], source: "",
            preferred: ""))
        chat.draft = store.draft
        chat.simple = Dialogue(
          question: Question(host: "codex", model: ""),
          turns: [Exchange(prompt: store.draft, failure: .trust)])
      }
      store.snapshot = sample
      store.snapshot.rows = name == "pierwsze-kroki" ? [] : rows
      store.conversations = name == "pierwsze-kroki" ? [] : [chat]
      store.snapshot.people = people
      store.snapshot.projectKey = rows[0].key
      if area == .history {
        store.selection = rows[0].id
        store.person = people.first { $0.name == "Ada" }!.id
      }
      let view = NSHostingView(
        rootView: Root(store: store, testing: true).frame(width: size.width, height: size.height)
          .environment(\.colorScheme, dark ? .dark : .light))
      let rect = NSRect(origin: .zero, size: size)
      let window = NSWindow(
        contentRect: rect, styleMask: [.borderless], backing: .buffered, defer: false)
      window.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
      window.contentView = view
      view.frame = rect
      view.layoutSubtreeIfNeeded()
      RunLoop.main.run(until: Date().addingTimeInterval(0.08))
      view.layoutSubtreeIfNeeded()
      let rep = view.bitmapImageRepForCachingDisplay(in: rect)!
      view.cacheDisplay(in: rect, to: rep)
      let png = rep.representation(using: .png, properties: [:])!
      check(png.count > 16000)
      try png.write(to: target.appendingPathComponent(name + ".png"))
      window.contentView = nil
    }
  }
  print("OK • PNG widoków aplikacji")
}
