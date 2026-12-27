#if !FIXTURE && !CHECK
  import AppKit
  import SwiftUI

  @main @MainActor final class Application: NSObject, NSApplicationDelegate, NSWindowDelegate {
    private let store = Store()
    private var window: NSWindow!
    static func main() {
      let app = NSApplication.shared
      let delegate = Application()
      app.delegate = delegate
      app.setActivationPolicy(.regular)
      withExtendedLifetime(delegate) { app.run() }
    }
    func applicationDidFinishLaunching(_ notification: Notification) {
      let w = NSWindow(
        contentRect: NSRect(x: 0, y: 0, width: 1190, height: 805),
        styleMask: [.titled, .resizable, .closable, .miniaturizable], backing: .buffered,
        defer: false)
      window = w
      w.isReleasedWhenClosed = false
      w.isRestorable = false
      w.delegate = self
      w.title = "Parley"
      w.contentView = NSHostingView(rootView: Root(store: store))
      w.contentMinSize = NSSize(width: 1000, height: 660)
      w.center()
      let main = NSMenu()
      func menu(_ label: String) -> NSMenu {
        let item = NSMenuItem()
        let m = NSMenu(title: label)
        main.addItem(item)
        item.submenu = m
        return m
      }
      let appMenu = menu("Parley")
      appMenu.addItem(
        withTitle: "O Parley", action: #selector(NSApplication.orderFrontStandardAboutPanel(_:)),
        keyEquivalent: "")
      appMenu.addItem(withTitle: "Ustawienia…", action: #selector(settings), keyEquivalent: ",")
        .target = self
      appMenu.addItem(.separator())
      appMenu.addItem(
        withTitle: "Ukryj Parley", action: #selector(NSApplication.hide(_:)), keyEquivalent: "h")
      appMenu.addItem(
        withTitle: "Zakończ Parley", action: #selector(NSApplication.terminate(_:)),
        keyEquivalent: "q")
      let file = menu("Zadanie")
      file.addItem(withTitle: "Nowe zadanie", action: #selector(newTask), keyEquivalent: "n")
        .target = self
      file.addItem(withTitle: "Wybierz folder…", action: #selector(pick), keyEquivalent: "o")
        .target = self
      file.addItem(
        withTitle: "Zamknij okno", action: #selector(NSWindow.performClose(_:)), keyEquivalent: "w")
      let edit = menu("Edycja")
      for (t, s, k) in [
        ("Cofnij", "undo:", "z"), ("Ponów", "redo:", "Z"), ("Wytnij", "cut:", "x"),
        ("Kopiuj", "copy:", "c"), ("Wklej", "paste:", "v"), ("Zaznacz wszystko", "selectAll:", "a"),
      ] {
        edit.addItem(withTitle: t, action: Selector(s), keyEquivalent: k)
      }
      let view = menu("Widok")
      for (i, a) in [Area.chat, .live, .history, .queue].enumerated() {
        let item = view.addItem(
          withTitle: a.rawValue, action: #selector(go(_:)), keyEquivalent: String(i + 1))
        item.target = self
      }
      view.addItem(withTitle: "Odśwież", action: #selector(refresh), keyEquivalent: "r").target =
        self
      menu("Pomoc").addItem(withTitle: "Pomoc Parley", action: #selector(help), keyEquivalent: "?")
        .target = self
      NSApp.mainMenu = main
      w.makeKeyAndOrderFront(nil)
      NSApp.activate()
    }
    @objc func go(_ sender: NSMenuItem) {
      if let area = Area(rawValue: sender.title) { store.navigate(area) }
    }
    @objc func refresh() { store.revision += 1 }
    @objc func settings() { store.navigate(.settings) }
    @objc func help() { store.navigate(.help) }
    @objc func pick() { store.pick() }
    @objc func newTask() { store.navigate(.new) }
    func windowShouldClose(_ sender: NSWindow) -> Bool {
      NSApp.terminate(self)
      return false
    }
    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
      if store.managingService {
        let alert = NSAlert()
        alert.messageText = "Trwa zmiana ustawień usługi"
        alert.informativeText = "Poczekaj na zakończenie operacji i spróbuj ponownie."
        alert.runModal()
        return .terminateCancel
      }
      if store.conversations.contains(where: { ($0.running && !$0.monitoring) || $0.simple != nil })
        || store.busy
      {
        let alert = NSAlert()
        alert.messageText = "Zakończyć Parley?"
        alert.informativeText =
          "Rozmowy bez pracy w tle zostaną przerwane. Sesje w tle i usługa będą działać nadal. Tymczasowe rozmowy i szkice znikną."
        alert.addButton(withTitle: "Wróć")
        alert.addButton(withTitle: "Zakończ")
        if alert.runModal() != .alertSecondButtonReturn { return .terminateCancel }
      }
      let jobs = store.conversations.compactMap(\.work)
      if !jobs.isEmpty {
        for job in jobs { job.cancel() }
        Task {
          for job in jobs { await job.value }
          sender.reply(toApplicationShouldTerminate: true)
        }
        return .terminateLater
      }
      return .terminateNow
    }
  }
#endif
