import AppKit
import SwiftUI

enum Area: String, CaseIterable, Identifiable {
  case start = "Start"
  case new = "Nowe zadanie"
  case chat = "Rozmowy"
  case live = "Aktywne sesje"
  case history = "Historia"
  case background = "Praca w tle"
  case service = "Zarządzaj usługą"
  case queue = "Kolejka usługi"
  case schedule = "Harmonogram"
  case memory = "Pamięć"
  case stats = "Statystyki"
  case logs = "Dzienniki"
  case models = "Dostawcy i modele"
  case settings = "Ustawienia"
  case help = "Pomoc"
  var id: Self { self }
  var icon: String {
    switch self {
    case .start: "house"
    case .new: "plus"
    case .chat: "bubble.left.and.bubble.right"
    case .live: "waveform.path.ecg"
    case .history: "clock"
    case .background: "moon.stars"
    case .service: "gearshape.2"
    case .queue: "tray.full"
    case .schedule: "calendar"
    case .memory: "books.vertical"
    case .stats: "chart.bar"
    case .logs: "list.bullet.rectangle"
    case .models: "cpu"
    case .settings: "gearshape"
    case .help: "questionmark.circle"
    }
  }
  var project: Bool { [.new, .background, .memory, .schedule, .stats, .logs].contains(self) }
  var monitor: Bool { [.live, .history, .queue].contains(self) }
}
@MainActor @Observable final class Conversation: Identifiable {
  let id = UUID(), channel = Channel()
  let title: String, folder: URL, attached: String?
  var draft: String
  var simple: Dialogue?
  var includeContext = true
  var work: Task<Void, Never>?
  var screen = ""
  var running = true
  var pid: Int?
  var status: String {
    if simple != nil {
      return running
        ? "Czekam na odpowiedź"
        : simple?.turns.last?.answer == nil ? "Brak odpowiedzi" : "Odpowiedź gotowa"
    }
    return running ? "Połączono" : "Zakończono"
  }
  var interactive = true
  var monitoring: Bool
  var local: Bool
  init(
    _ title: String, _ dir: URL, _ text: String, attached: String? = nil, monitoring: Bool = false,
    local: Bool = false
  ) {
    self.title = title
    folder = dir
    draft = text
    self.attached = attached
    self.monitoring = monitoring
    self.local = local
  }
  func observe() {
    Task {
      while running {
        let (value, alive) = await channel.update()
        if let value, screen != value { screen = value }
        running = alive
        try? await Task.sleep(for: .milliseconds(value == nil ? 150 : 65))
      }
    }
  }
}
@MainActor struct Decision {
  var title: String
  var detail: String
  var confirm: String
  var destructive: Bool {
    ["Zatrzymaj", "Odinstaluj", "Usuń", "Wyczyść", "Anuluj zadanie"].contains(confirm)
  }
  var action: @MainActor () async throws -> Void
}
@MainActor @Observable final class Store {
  let client = Client()
  var area = Area.start
  var folder: URL?
  var providers = [Provider]()
  var version = ""
  var online = false
  var queued = 0
  var checking = true
  var startLoaded = false
  var host = "" {
    didSet {
      if oldValue != host {
        teamWrite = false
        access = .standard
        model = ""
      }
    }
  }
  var model = ""
  private var newDraft = ""
  private struct Recovery {
    let source: Conversation, folder: URL?, host: String, model: String, simple: Bool
  }
  private var recovery: Recovery?
  var draft: String {
    get { recovery?.source.draft ?? newDraft }
    set {
      if let recovery { recovery.source.draft = newValue } else { newDraft = newValue }
    }
  }
  var simple = true
  var access = Access.standard
  var teamWrite = false
  var privacy = true
  var background = false
  var conversations = [Conversation]()
  var conversation: UUID?
  var selection: String?
  var person: String?
  var filter = ""
  var onlyProject = false
  var snapshot = Snapshot()
  var current: Session? { snapshot.rows.first { $0.id == selection } }
  var chat: Conversation? { conversations.first { $0.id == conversation } }
  var error = ""
  var message = ""
  var decision: Decision?
  var busy = false
  var managingService = false
  func conversation(for session: Session) -> Conversation? {
    conversations.first { c in
      c.running && !c.monitoring
        && ((session.hostPID != nil && c.pid == session.hostPID)
          || (c.attached == session.session && session.key == snapshot.projectKey
            && c.folder == folder))
    }
  }
  var chatSession: Session? {
    guard let c = chat else { return nil }
    return snapshot.rows.first { conversation(for: $0)?.id == c.id }
  }
  var available: [Provider] {
    providers.filter {
      $0.coordinator && $0.installed && ["pi", "codex", "claude"].contains($0.id)
    }
  }
  var revision = 0
  var logID = ""
  var logAgent = ""
  var jobID = ""
  var submissionKey = UUID().uuidString
  var lastKey = ""
  var query: Query {
    Query(
      history: area == .start || area == .history || area == .queue,
      selection: area.monitor ? selection : nil,
      person: area.monitor ? person : nil, folder: folder?.path)
  }
  var refreshID: String {
    "\(area.rawValue)|\(selection ?? "")|\(person ?? "")|\(folder?.path ?? "")|\(revision)"
  }
  private var reading = false
  private var connecting = false

  // Switch editors only. Reuse the text the user has in front of them,
  // never the accumulated context or another unfinished task.
  func recover(_ chat: Conversation, with alternative: String?) {
    guard !busy, area == .chat, !chat.running, let dialogue = chat.simple,
      dialogue.turns.last?.failure == .trust
    else { return }
    if let alternative {
      guard alternative != "codex", available.contains(where: { $0.id == alternative }) else {
        return
      }
    }
    let previous = Recovery(source: chat, folder: folder, host: host, model: model, simple: simple)
    navigate(.new)
    recovery = previous
    folder = chat.folder
    host = alternative ?? "codex"
    model = alternative == nil ? dialogue.question.model : ""
    simple = alternative != nil
    teamWrite = false
    access = simple ? .standard : .codexRead
    background = false
    privacy = true
    message = "Przeniesiono szkic bez historii rozmowy. Sprawdź folder i treść przed wysłaniem."
  }

  func navigate(_ next: Area) {
    if area != next {
      selection = nil
      person = nil
      snapshot = Snapshot()
      filter = ""
      onlyProject = false
      if next == .start { startLoaded = false }
      if area == .new {
        if let prior = recovery {
          recovery = nil
          folder = prior.folder
          host = prior.host
          model = prior.model
          simple = prior.simple
          privacy = true
          background = false
        }
        teamWrite = false
        access = .standard
      }
      area = next
      error = ""
      message = ""
    }
  }
  func close(_ chat: Conversation) {
    let remove: @MainActor () -> Void = {
      self.conversations.removeAll { $0.id == chat.id }
      self.conversation = self.conversations.last?.id
    }
    if chat.simple != nil {
      ask(
        "Zamknąć tymczasową rozmowę?",
        "Utracisz pytania, odpowiedzi i szkic w aplikacji. Jeśli chcesz zachować wynik, wróć i skopiuj go. Historia dostawcy może pozostać.",
        "Usuń"
      ) { remove() }
    } else {
      remove()
    }
  }
  func show(_ row: Session) {
    if let chat = conversation(for: row) {
      conversation = chat.id
      navigate(.chat)
    } else {
      navigate(row.queue ? .queue : row.live ? .live : .history)
      selection = row.id
    }
  }
  func pick(_ use: ((URL) -> Void)? = nil) {
    let open = NSOpenPanel()
    open.canChooseDirectories = true
    open.canChooseFiles = false
    open.allowsMultipleSelection = false
    open.prompt = "Wybierz folder"
    if open.runModal() == .OK, let url = open.url?.resolvingSymlinksInPath() {
      if let use {
        use(url)
        return
      }
      guard url != folder else { return }
      teamWrite = false
      access = .standard
      privacy = true
      background = false
      folder = url
      person = nil
      logID = ""
      logAgent = ""
      error = ""
      message = ""
      snapshot = Snapshot()
      revision += 1
    }
  }
  func fail(_ e: Error) {
    if !(e is CancellationError) { error = (e as? Failure)?.rawValue ?? Failure.response.rawValue }
  }
  func bootstrap() async {
    defer { checking = false }
    do {
      version = try await client.text(.version, Client.home)
      guard version == "parley 0.17.0" else { throw Failure.cli }
      try await catalog()
      await ping()
    } catch { fail(error) }
  }
  func catalog(_ refresh: Bool = false) async throws {
    providers = try await client.models(Client.home, refresh: refresh)
    if !available.contains(where: { $0.id == host }) {
      host = available.first?.id ?? ""
      model = ""
    }
  }
  func ping() async {
    guard !connecting else { return }
    connecting = true
    defer { connecting = false }
    let info = try? await client.run(.ping, Client.home).first
    online = info?.s("status") == "running" && info?.n("version") == 1
    queued = info?.n("queued") ?? 0
  }
  func update() async {
    guard !reading else { return }
    reading = true
    defer { reading = false }
    let q = query
    do {
      let value = try await client.read(q)
      guard q == query, !Task.isCancelled else { return }
      snapshot = value
      if area == .start { startLoaded = true }
      if let person, !value.people.contains(where: { $0.id == person }) { self.person = nil }
    } catch { fail(error) }
  }
  func observe() async {
    while reading && !Task.isCancelled { try? await Task.sleep(for: .milliseconds(80)) }
    while !Task.isCancelled {
      if area.monitor || area == .chat || area == .start { await update() }
      if [.queue, .settings, .start].contains(area) && !checking { await ping() }
      guard area.monitor || area == .chat || area == .start || area == .settings else { return }
      let delay =
        NSApp?.isActive == false
        ? 15 : (area == .live || area == .chat || current?.live == true || area == .queue ? 3 : 10)
      try? await Task.sleep(for: .seconds(delay))
    }
  }
  func ask(
    _ title: String, _ detail: String, _ confirm: String,
    action: @escaping @MainActor () async throws -> Void
  ) {
    guard !busy, decision == nil else { return }
    decision = Decision(title: title, detail: detail, confirm: confirm, action: action)
  }
  func perform(_ action: @escaping @MainActor () async throws -> Void) {
    guard !busy else { return }
    busy = true
    error = ""
    message = ""
    Task {
      defer { busy = false }
      do { try await action() } catch { fail(error) }
    }
  }
  func mutate(_ command: Command, _ title: String, _ detail: String, _ confirm: String) {
    guard let dir = folder else { return }
    ask(title, dir.path + "\n" + detail, confirm) {
      _ = try await self.client.text(command, dir)
      self.message = "Gotowe. Odświeżono dane projektu."
      self.revision += 1
    }
  }
  func launch(
    _ cmd: Command, _ title: String, at dir: URL, draft: String = "", attach: String? = nil,
    monitor: Bool = false, local: Bool = false
  ) async throws {
    guard version == "parley 0.17.0" else { throw Failure.cli }
    let chat = Conversation(title, dir, draft, attached: attach, monitoring: monitor, local: local)
    switch cmd {
    case .schedule, .demo: chat.interactive = false
    default: break
    }
    try await chat.channel.start(cmd, at: dir)
    chat.pid = await chat.channel.processID
    conversations.append(chat)
    conversation = chat.id
    chat.observe()
    navigate(.chat)
  }
  func openTask(resume: String? = nil, resumeWrite: Bool = false, resumePrivate: Bool = false) {
    guard let dir = folder else { return }
    let bg = background
    let text = resume == nil ? draft : ""
    let write = resume == nil ? teamWrite : resumeWrite
    let cmd =
      resume.map { Command.resume($0, bg, write, resumePrivate) }
      ?? .chat(host, model, privacy, bg, access, write)
    guard (try? cmd.arguments()) != nil else {
      error = Failure.invalid.rawValue
      return
    }
    let rights =
      (resume == nil
        ? (access == .standard
          ? "Ustawienia programu mogą zezwalać na zmiany bez dodatkowego pytania" : access.rawValue)
        : "Uprawnienia prowadzącego według jego konfiguracji")
      + (write
        ? ". Zezwalasz na zapis przez zespół w tej sesji. Zmiany plików mogą być trwałe."
        : ". Bez dodatkowej zgody na zapis zespołu.")
    let name = resume ?? host.capitalized
    let privacyInfo =
      resume != nil
      ? (resumePrivate
        ? "Wróci zespół bez pamięci projektu i wymiany między zespołami."
        : "Wrócą zapisane ustawienia prywatności i zespół.")
      : privacy
        ? "Bez pamięci projektu i wymiany między zespołami. Historia dostawcy może pozostać."
        : "Pamięć może udostępnić fragmenty rozmów i pobrać model ok. 531 MB."
    ask(
      resume == nil ? "Otworzyć rozmowę?" : "Wznowić zespół?",
      "\(name) · \(dir.path)\n\(privacyInfo)\n\(rights)\nProwadzący działa z uprawnieniami swojego programu. Dane mogą trafić do dostawcy i naliczyć opłaty. Treść wyślesz po sprawdzeniu ekranu.",
      bg ? "Otwórz w tle" : "Otwórz"
    ) {
      self.teamWrite = false
      self.access = .standard
      self.background = false
      self.privacy = true
      var next = cmd
      var id: String?
      if bg {
        let result = try await self.client.text(cmd, dir)
        guard let first = result.split(separator: " ").first, Validation.id(String(first)) else {
          throw Failure.response
        }
        self.message = "Sesję \(first) znajdziesz w sekcji Praca w tle."
        id = String(first)
        next = .control(.attach, String(first))
      }
      let fromRecovery = self.recovery != nil
      try await self.launch(next, name, at: dir, draft: text, attach: id)
      if let id {
        self.message =
          "Sesja \(id) działa w tle. Gdy połączenie się zamknie, poszukaj jej w sekcji Praca w tle."
      }
      if resume == nil && !fromRecovery { self.draft = "" }
    }
  }
  func monitor(_ local: Bool) {
    let dir = folder ?? Client.home
    let command: Command =
      local ? .monitor(true) : current.map { .projectMonitor($0.key) } ?? .monitor(false)
    perform {
      try await self.launch(
        command, local ? "Monitor projektu" : "Operacje na żywo", at: dir, monitor: true,
        local: local)
    }
  }
  func key(_ key: InputKey, for c: Conversation) {
    let expected = c.screen
    let send: @MainActor () async throws -> Void = {
      try await c.channel.key(key, expected: c.monitoring || key == .interrupt ? nil : expected)
    }
    if !c.monitoring && [.space, .enter, .interrupt, .tab].contains(key) {
      ask(
        "Przekazać „\(key.rawValue)”?",
        "Sprawdź zaznaczoną opcję w rozmowie \(c.title). Ten klawisz może zatwierdzić dostęp lub działanie.\n\(c.folder.path)",
        "Przekaż", action: send)
    } else {
      perform(send)
    }
  }
}
