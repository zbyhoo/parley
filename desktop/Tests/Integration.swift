import Foundation

func integration() async throws {
  let root = URL(fileURLWithPath: ProcessInfo.processInfo.environment["HOME"]!)
  let api = Client()
  let providers = try await api.models(root)
  check(providers.contains { $0.id == "codex" && $0.installed })
  let index = try await api.read(.init(history: true))
  check(index.rows.count > 100 && !index.incomplete)
  check(index.rows.contains { $0.session == "team0" })
  var request = Query(history: true)
  request.selection = index.rows.first { $0.session == "team0" }!.id
  let list = try await api.read(request)
  check(list.content == nil)
  let worker = list.people.first { $0.name == "Ada" }!
  check(worker.total?.total == 57 && worker.parent == "Jan")
  request.person = worker.id
  let detail = try await api.read(request)
  check(detail.content?.task == "Przejrzyj opis")
  check(detail.content!.answer.contains("Gotowe") && !detail.content!.answer.contains("HIDDEN"))
  request.person = "błędny"
  check(try await api.read(request).content == nil)
  let plans = try await api.plans()
  check(plans.count == 2 && !plans[0].write)
  let id = try await api.run(.submit("demo", "audit", "one"), root).first!.s("id")
  check(!id.isEmpty)
  check(try await api.run(.submit("demo", "audit", "one"), root).first!.s("id") == id)
  for _ in 0..<120 {
    if try await api.run(.job(.status, id), root).first!.s("status") == "done" { break }
    try await Task.sleep(for: .milliseconds(100))
  }
  let events = try await api.run(.events(id, 0), root).first!
  check(events.b("terminal") && events.rows("events").last?.s("status") == "done")
  check(try await api.run(.events(id, events.n("cursor")), root).first!.rows("events").isEmpty)
  check(try await api.run(.job(.result, id), root).first!.s("answer") == "OK fixture")
  let start = ContinuousClock.now
  for _ in 0..<10 { _ = try await api.read(.init(history: true)) }
  print("10 odświeżeń, 1100 zapisów", start.duration(to: .now))
  try await render(detail)
  try await flows(api, root)
  try await userFlow(root)
  try await acceptance(root)
  let c = Channel()
  try await c.start(.chat("codex", "", true, false), at: root)
  var last = ""
  for _ in 0..<80 {
    let (screen, alive) = await c.update()
    if let screen { last = screen }
    if last.contains("Czy kontynuować?") || !alive { break }
    try await Task.sleep(for: .milliseconds(50))
  }
  check(last.contains("Czy kontynuować?"))
  check(!last.contains("Otrzymano"))
  do {
    try await c.insert("tak", expected: "Inne pytanie")
    check(false)
  } catch Failure.changed {}
  try await c.insert("nie", expected: last)
  try await Task.sleep(for: .milliseconds(100))
  let (typed, active) = await c.update()
  check(active && typed?.contains("nie") == true)
  try await c.key(.enter, expected: typed)
  for _ in 0..<50 {
    let (screen, alive) = await c.update()
    if let screen { last = screen }
    if !alive { break }
    try await Task.sleep(for: .milliseconds(50))
  }
  check(last.contains("Otrzymano <nie>"))
  print("OK • PTY i ręczna odmowa")
  print("OK • czytnik, kolejka, klucz, wynik, zdarzenia")
}
