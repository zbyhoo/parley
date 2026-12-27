import Darwin
import Foundation

@MainActor func acceptance(_ dir: URL) async throws {
  let store = Store()
  await store.bootstrap()
  check(store.simple)
  await store.update()
  check(try await store.client.monitorCount() == store.snapshot.rows.count)
  try await trustRecovery(dir)
  let latest = store.snapshot.rows.first { $0.session == "team0" }!
  store.show(latest)
  check(store.area == .history && store.selection == latest.id)
  await store.update()
  check(!store.snapshot.people.isEmpty)
  store.navigate(.new)
  store.folder = dir
  store.host = "codex"
  store.draft = "Prośba\n!nie uruchamiaj $(echo 42)"
  store.askQuestion()
  check(store.decision != nil && store.conversations.isEmpty)
  let send = store.decision!
  store.decision = nil
  try await send.action()
  let chat = store.chat!
  check(chat.simple != nil && chat.screen.isEmpty)
  for _ in 0..<120 where chat.running { try await Task.sleep(for: .milliseconds(50)) }
  check(!chat.running && chat.simple!.turns.last?.answer == "Odpowiedź Łódź")
  chat.draft = "Kolejne pytanie"
  store.askQuestion(chat)
  let next = store.decision!
  store.decision = nil
  try await next.action()
  for _ in 0..<120 where chat.running { try await Task.sleep(for: .milliseconds(50)) }
  check(chat.simple!.turns.last?.answer == "Kontynuacja")
  store.close(chat)
  check(store.decision?.destructive == true && store.conversations.count == 1)
  store.decision = nil
  for host in ["pi", "claude"] {
    let question = Question(host: host, model: "test")
    let answer = try await question.run("Pytanie", at: dir)
    check(answer.text == "Odpowiedź Łódź")
    if host == "pi" {
      check(answer.session != nil)
      check(try await question.run("Dalej", at: dir, resume: answer.session).text == "Wznowiono")
    }
  }
  for text in ["błąd", "brak końca", "odmowa"] {
    do {
      _ = try await Question(host: "codex", model: "").run(text, at: dir)
      check(false)
    } catch is Failure {}
  }
  let sample = #"{"type":"item.completed","item":{"type":"agent_message","text":"unfinished"}}"#
  for last in [
    #"{"type":"turn.completed","status":"failed"}"#, #"{"type":"turn.completed","error":"denied"}"#,
    #"{"type":"turn.completed","stop_reason":"length"}"#,
  ] {
    check(
      (try? Question(host: "codex", model: "").result(Data((sample + "\n" + last).utf8))) == nil)
  }
  let pending = Task { try await Question(host: "codex", model: "").run("czekaj", at: dir) }
  try await Task.sleep(for: .milliseconds(350))
  pending.cancel()
  do {
    _ = try await pending.value
    check(false)
  } catch is CancellationError {}
  check((try? Question(host: "codex", model: "--team-write").arguments()) == nil)
  check(try Access.codexEdit.arguments("codex", team: true).contains("--team-write"))
  check((try? Access.codexEdit.arguments("codex", team: false)) == nil)
  check((try? Access.claudePlan.arguments("codex", team: false)) == nil)
  check(!Question.valid(String(repeating: "A", count: 128001)))
  check((try? Question(host: "pi", model: "").arguments(resume: "../../plik")) == nil)
  store.access = .codexEdit
  store.teamWrite = true
  store.host = "pi"
  check(!store.teamWrite && store.access == .standard)
  check(
    try Command.chat("claude", "", true, false, .claudePlan, true).arguments().suffix(3) == [
      "--permission-mode", "plan", "--team-write",
    ])
  check(try Command.resume("safe", false, true).arguments().last == "--team-write")
  check(try Command.resume("safe", false, false, true).arguments().last == "--private")
  let current = try await store.client.rules()
  do {
    try await store.client.changeRule(.remove("demo", "audit"), revision: current.revision)
    check(false)
  } catch is Failure {}
  check(try await store.client.rules().entries.count == 2)
  for share in Sharing.allCases {
    _ = try await store.client.text(.enableMemory(share, false), dir)
    let status = try await store.client.run(.memory(.status), dir).first!
    check(status.b("share") == (share == .all) && status.b("local") == (share == .pi))
  }
  print("OK • pytanie przez stdin, kontynuacja, błędy, anulowanie, dostęp i pamięć")
}

func adminAcceptance(_ dir: URL) async throws {
  let api = Client()
  let policy = dir.appendingPathComponent(".local/state/parley/service/policy.json")
  let original = try Data(contentsOf: policy)
  let initial = dir.appendingPathComponent("initial-policy")
  try FileManager.default.moveItem(at: policy, to: initial)
  let emptyList = try await api.rules()
  check(emptyList.entries.isEmpty)
  let first = RuleEdit(
    project: "nowy", name: "przeglad", folder: dir.path, host: "codex", prompt: "Opisz projekt")
  try await api.changeRule(first, revision: emptyList.revision)
  let initialList = try await api.rules()
  check(
    initialList.entries.count == 1 && initialList.entries.first?.write == false
      && initialList.entries.first?.mcp == "none")
  try FileManager.default.moveItem(at: policy, to: dir.appendingPathComponent("new-policy"))
  try FileManager.default.moveItem(at: initial, to: policy)
  let rules = try await api.rules()
  let edit = RuleEdit(
    project: "demo", name: "przeglad", folder: dir.path, host: "codex", model: "",
    prompt: "Opisz folder")
  try await api.changeRule(edit, revision: rules.revision)
  let fresh = try await api.rules()
  check(fresh.entries.count == rules.entries.count + 1)
  let data = try Data(contentsOf: policy)
  let parsed = try JSONSerialization.jsonObject(with: data) as! [String: Any]
  let project = parsed["demo"] as! [String: Any]
  check(project["observe"] as? Bool == true)
  let tasks = project["tasks"] as! [String: [String: Any]]
  check(tasks["przeglad"]?["mcp"] == nil && tasks["audit"]?["mcp"] as? String == "read")
  let files = try FileManager.default.contentsOfDirectory(
    at: policy.deletingLastPathComponent(), includingPropertiesForKeys: nil)
  let backup = files.first { $0.lastPathComponent.hasPrefix("policy.backup-") }!
  check(try Data(contentsOf: backup) == original)
  for file in [backup, policy] {
    var meta = stat()
    check(lstat(file.path, &meta) == 0 && meta.st_mode & 0o777 == 0o600)
  }
  do {
    try await api.changeRule(edit, revision: rules.revision)
    check(false)
  } catch is Failure {}
  check(try Data(contentsOf: policy) == data)
  var bad = edit
  bad.host = "sh"
  bad.name = "bad"
  do {
    try await api.changeRule(bad, revision: fresh.revision)
    check(false)
  } catch is Failure {}
  check(chmod(policy.path, 0o644) == 0)
  do {
    _ = try await api.rules()
    check(false)
  } catch is Failure {}
  check(chmod(policy.path, 0o600) == 0)
  let moved = dir.appendingPathComponent("moved")
  try FileManager.default.moveItem(at: policy, to: moved)
  do {
    _ = try await api.rules()
    check(false)
  } catch is Failure {}
  try FileManager.default.createSymbolicLink(at: policy, withDestinationURL: moved)
  do {
    _ = try await api.rules()
    check(false)
  } catch is Failure {}
  try FileManager.default.removeItem(at: policy)
  try FileManager.default.moveItem(at: moved, to: policy)
  let changed = data + Data([10])
  try changed.write(to: policy)
  do {
    try await api.changeRule(.remove("demo", "przeglad"), revision: fresh.revision)
    check(false)
  } catch is Failure {}
  check(try Data(contentsOf: policy) == changed)
  let again = try await api.rules()
  try await api.changeRule(.remove("demo", "przeglad"), revision: again.revision)
  check(try await api.rules().entries.count == rules.entries.count)
  try await api.manage(.install)
  let plist = dir.appendingPathComponent("Library/LaunchAgents/org.parley.runtime.plist")
  let unit = try Data(contentsOf: plist)
  try Data("changed".utf8).write(to: plist)
  do {
    try await api.manage(.start)
    check(false)
  } catch is Failure {}
  try unit.write(to: plist)
  try await api.manage(.start)
  check(try await api.diagnose().loaded)
  let db = policy.deletingLastPathComponent().appendingPathComponent("state.sqlite")
  let empty = try Data(contentsOf: db)
  let running = try Data(contentsOf: dir.appendingPathComponent("running.sqlite"))
  try running.write(to: db)
  do {
    try await api.manage(.stop)
    check(false)
  } catch Failure.active {}
  try empty.write(to: db)
  let busy = dir.appendingPathComponent("busy")
  try Data().write(to: busy)
  do {
    try await api.manage(.stop)
    check(false)
  } catch Failure.active {}
  try FileManager.default.removeItem(at: busy)
  do {
    try await api.manage(.uninstall)
    check(false)
  } catch is Failure {}
  try await api.manage(.stop)
  try await api.manage(.uninstall)
  try await aliasAcceptance(dir, plist, unit)
  try await homebrewAcceptance(dir, plist, unit)
  try Data().write(to: dir.appendingPathComponent("denied"))
  do {
    try await api.manage(.install)
    check(false)
  } catch is Failure {}
  print("OK • atrapy administracji, blokada pracy, reguły, 0600, kopia, konflikt i odmowa")
}
