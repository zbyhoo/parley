import Foundation

@MainActor func trustRecovery(_ root: URL) async throws {
  let dir = root.appendingPathComponent("Zwykły folder")
  try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: false)
  try Data().write(to: dir.appendingPathComponent("refuse"))
  let q = Question(host: "codex", model: "")
  for (input, folder, expected) in [
    ("inna przyczyna", root, Failure.provider), ("duży błąd", root, Failure.trust),
    (String(repeating: "x", count: 126000), dir, Failure.trust),
  ] {
    do {
      _ = try await q.run(input, at: folder)
      check(false)
    } catch let error as Failure { check(error == expected) }
  }
  let store = Store()
  await store.bootstrap()
  store.navigate(.new)
  store.folder = dir
  store.host = "codex"
  store.model = "old-model"
  let text = "Przeczytaj opis.\nWskaż trzy zalety."
  store.draft = text
  store.askQuestion()
  let send = store.decision!
  store.decision = nil
  try await send.action()
  let chat = store.chat!
  await chat.work?.value
  check(!chat.running && chat.draft == text && chat.simple?.turns.last?.failure == .trust)
  check(!FileManager.default.fileExists(atPath: dir.appendingPathComponent(".git").path))
  store.folder = root
  store.draft = "Inny, jeszcze niewysłany szkic"
  store.background = true
  store.teamWrite = true
  store.privacy = false
  chat.draft += " Dopisek"
  store.recover(chat, with: "claude")
  check(store.area == .new && store.simple && store.host == "claude" && store.model.isEmpty)
  check(store.folder == dir && store.draft == text + " Dopisek" && store.decision == nil)
  check(!store.teamWrite && !store.background && store.privacy)
  check(store.conversations.count == 1 && !chat.running)
  store.navigate(.chat)
  check(store.draft == "Inny, jeszcze niewysłany szkic" && store.folder == root)
  store.recover(chat, with: nil)
  check(!store.simple && store.host == "codex" && store.model == "old-model")
  check(store.area == .new && store.folder == dir && store.draft == text + " Dopisek")
  check(store.access == .codexRead && !store.teamWrite && !store.background && store.privacy)
  check(store.decision == nil && store.conversations.count == 1 && !chat.running)
  store.openTask()
  check(store.decision != nil && store.conversations.count == 1)
  let confirm = store.decision!
  store.decision = nil
  try await confirm.action()
  let interactive = store.chat!
  for _ in 0..<120 {
    if interactive.screen.contains("Czy kontynuować?") || !interactive.running { break }
    try await Task.sleep(for: .milliseconds(50))
  }
  check(interactive.running && interactive.screen.contains("Czy kontynuować?"))
  check(interactive.draft == text + " Dopisek" && !interactive.screen.contains("Przeczytaj"))
  check(store.draft == "Inny, jeszcze niewysłany szkic" && store.folder == root)
  await interactive.channel.stop()
  for _ in 0..<60 where interactive.running { try await Task.sleep(for: .milliseconds(50)) }
  check(!interactive.running)
  print("OK • odmowa zaufania, długi stderr, powrót do szkicu i wybór bez wysyłania")
}
