import Foundation

func until(_ c: Channel, _ word: String) async throws -> String {
  var last = ""
  for _ in 0..<120 {
    let (screen, alive) = await c.update()
    if let screen { last = screen }
    if last.contains(word) || !alive { break }
    try await Task.sleep(for: .milliseconds(50))
  }
  check(last.contains(word), "Oczekiwano \(word)")
  return last
}

func flows(_ api: Client, _ root: URL) async throws {
  let c = Channel()
  try await c.start(.resume("restore", false), at: root)
  _ = try await until(c, "Czy kontynuować?")
  let pid = await c.processID
  let snapshot = try await api.read(Query(history: false))
  check(snapshot.rows.contains { $0.session == "resume0" && $0.hostPID == pid })
  let clock = ContinuousClock.now
  await c.stop()
  for _ in 0..<70 {
    if await !c.update().1 { break }
    try await Task.sleep(for: .milliseconds(30))
  }
  check(await !c.update().1 && clock.duration(to: .now) < Duration.seconds(2))
  let screenID = try await api.text(.chat("codex", "", true, true), root).components(
    separatedBy: " ")[0]
  check(Validation.id(screenID))
  check(try await api.text(.ps, root).contains(screenID))
  let background = Channel()
  try await background.start(.control(.attach, screenID), at: root)
  _ = try await until(background, "Połączono")
  _ = try await api.text(.control(.detach, screenID), root)
  _ = try await api.text(.control(.stop, screenID), root)
  check(try await !api.text(.ps, root).contains(screenID))
  print("OK • wznowienie, sygnały, obsługa tła")
  check(try await api.run(.memory(.status), root).first!.b("enabled"))
  check(try await api.run(.memory(.recent), root).first!.s("question") == "Plan miasta")
  check(try await api.run(.memory(.search, "miasta"), root).first!.s("answer") == "Gotowy")
  check(try await api.run(.memory(.read, "1"), root).first!.s("answer") == "Gotowy")
  check(try await api.run(.memory(.context, "1"), root).count == 1)
  _ = try await api.text(.memory(.forget, "sample"), root)
  check(try await api.run(.memory(.recent), root).isEmpty)
  _ = try await api.text(.memory(.disable), root)
  check(try await !api.run(.memory(.status), root).first!.b("enabled"))
  _ = try await api.text(.enableMemory(.local, false), root)
  let add = try await api.text(.add("3d", "codex", "model", "Sprawdź dane"), root)
  let jobs = try await api.run(.schedule(.list), root)
  check(jobs.count == 1 && jobs[0].sub("task").s("task") == "Sprawdź dane")
  let id = jobs[0].s("id")
  check(add.hasPrefix(id))
  check(try await api.run(.result(id), root).first!.fields.isEmpty)
  _ = try await api.text(.remove(id), root)
  check(try await api.run(.schedule(.list), root).isEmpty)
  check(try await api.text(.notify(.on), root).hasSuffix(" on"))
  check(try await api.text(.notify(.off), root).hasSuffix(" off"))
  check(try await api.run(.logs("sample", "Jan"), root).count == 1)
  check(try await api.run(.stats, root).contains { $0.n("total") == 83 })
  print("OK • pamięć, harmonogram, powiadomienia, dziennik i statystyki")
  let cancel = try await api.run(.submit("demo", "slow", "two"), root).first!.s("id")
  _ = try await api.run(.job(.cancel, cancel), root)
  for _ in 0..<100 {
    if try await api.run(.job(.status, cancel), root).first?.s("status") == "cancelled" { break }
    try await Task.sleep(for: .milliseconds(50))
  }
  check(
    try await api.run(.history, root).contains {
      $0.s("id") == cancel && $0.s("status") == "cancelled"
    })
  do {
    _ = try await api.run(.submit("demo", "unknown", "xxx"), root)
    check(false)
  } catch Failure.operation {}
  let monitor = Channel()
  try await monitor.start(.monitor(false), at: root)
  _ = try await until(monitor, "PARLEY")
  try await monitor.key(.enter, expected: nil)
  _ = try await until(monitor, "Projekt")
  try await monitor.monitor(.close)
  for _ in 0..<100 {
    if await !monitor.update().1 { break }
    try await Task.sleep(for: .milliseconds(50))
  }
  if await monitor.update().1 {
    await monitor.stop()
    check(false)
  }
  print("OK • anulowanie, odmowa i pełnoekranowy monitor PTY")
}

@MainActor func userFlow(_ root: URL) async throws {
  let store = Store()
  await store.bootstrap()
  check(store.online && store.available.contains { $0.id == "codex" })
  store.navigate(.new)
  store.folder = root
  store.host = "codex"
  store.draft = "Sprawdź dane"
  store.openTask()
  check(store.decision != nil && store.conversations.isEmpty)
  store.decision = nil
  check(store.conversations.isEmpty)
  store.openTask()
  let open = store.decision!
  store.decision = nil
  try await open.action()
  guard let chat = store.chat else {
    check(false)
    return
  }
  check(store.area == .chat && chat.draft == "Sprawdź dane" && store.draft.isEmpty)
  for _ in 0..<100 {
    if chat.screen.contains("Czy kontynuować?") { break }
    try await Task.sleep(for: .milliseconds(50))
  }
  await store.update()
  check(store.chatSession != nil)
  store.key(.enter, for: chat)
  check(store.decision != nil)
  store.decision = nil
  try await Task.sleep(for: .milliseconds(300))
  check(!chat.screen.contains("Otrzymano") && chat.running)
  await chat.channel.stop()
  for _ in 0..<40 {
    if !chat.running { break }
    try await Task.sleep(for: .milliseconds(100))
  }
  check(!chat.running)
  let request = RoleDraft(
    name: "Ada", role: "Redakcja", provider: "pi", model: "local", effort: "low")
  check(request.message?.contains("tylko do odczytu") == true)
  check(RoleDraft(name: "--option", role: "Test", provider: "pi").message == nil)
  print("OK • przebieg w aplikacji, anulowana zgoda i powiązanie sesji")
}
