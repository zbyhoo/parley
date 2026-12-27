import SwiftUI

struct UnitState: Equatable, Sendable {
  let installed: Bool, loaded: Bool
  var usesAlias = false
  var program: ServiceUnit.Program?
  func permits(_ op: ServiceAction) -> Bool {
    switch op {
    case .install: !installed && !loaded
    case .start: installed && !loaded
    case .uninstall: installed && !loaded && !usesAlias
    case .stop: installed && loaded
    }
  }
}
enum ServiceAction: String, CaseIterable, Sendable {
  case install = "Zainstaluj"
  case start = "Uruchom"
  case stop = "Zatrzymaj"
  case uninstall = "Odinstaluj"
  func expected(after state: UnitState) -> UnitState {
    UnitState(
      installed: self != .uninstall, loaded: self == .start, usesAlias: state.usesAlias,
      program: state.program)
  }
  var warning: String {
    switch self {
    case .install:
      "Zapisze plik automatycznego startu dla Twojego konta. Usługa włączy się po następnym logowaniu. Możesz ją też uruchomić tutaj."
    case .start:
      "Włączy usługę. Może od razu wznowić kolejkę, przekazać dane dostawcom, zmienić pliki i naliczyć opłaty."
    case .stop:
      "Wyłączy obsługę kolejki do ponownego uruchomienia lub logowania. Zatrzymanie będzie zablokowane przy aktywnych zadaniach."
    case .uninstall:
      "Usunie plik automatycznego startu z Twojego konta. Historia, kolejka, reguły i program Parley pozostaną na dysku."
    }
  }
}
struct RuleEdit: Encodable, Sendable {
  var project = "", name = "", folder = "", host = "codex", model = "", prompt = ""
  var remove = false
  static func remove(_ project: String, _ name: String) -> Self {
    Self(project: project, name: name, remove: true)
  }
  var hint: String? {
    if !Validation.id(project) || !Validation.id(name) {
      return "Podaj obie nazwy bez spacji i polskich znaków."
    }
    if folder.isEmpty || folder == "/" { return "Wybierz folder konkretnego projektu." }
    if !model.isEmpty && !Validation.model(model) {
      return "Sprawdź nazwę modelu lub pozostaw puste pole."
    }
    if !Validation.message(prompt) {
      return "Opisz zadanie zwykłym tekstem, do 64 kB, bez poleceń."
    }
    return nil
  }
  var valid: Bool {
    Validation.id(project) && Validation.id(name)
      && (remove
        || (folder.hasPrefix("/") && folder != "/"
          && ["codex", "pi", "claude", "agy"].contains(host)
          && (model.isEmpty || Validation.model(model)) && Validation.message(prompt)))
  }
}
struct Rule: Decodable, Identifiable, Sendable {
  var project: String, name: String, folder: String, write: Bool, mcp: String
  var id: String { project + "/" + name }
}
struct Rules: Decodable, Sendable {
  let entries: [Rule], revision: String
}
extension Client {
  private func policy<T: Decodable>(_ request: String) throws -> T {
    guard let ptr = request.withCString({ parley_policy($0) }) else {
      throw request == "list" ? Failure.policy : Failure.conflict
    }
    defer { parley_release(ptr) }
    return try JSONDecoder().decode(T.self, from: Data(bytes: ptr, count: strlen(ptr)))
  }
  func rules() async throws -> Rules {
    try await Task.detached { try policy("list") as Rules }.value
  }
  func changeRule(_ edit: RuleEdit, revision: String) async throws {
    struct Update: Encodable { let edit: RuleEdit, revision: String }
    guard edit.valid else { throw Failure.invalid }
    try await Task.detached {
      let data = try JSONEncoder().encode(Update(edit: edit, revision: revision))
      switch try policy(String(decoding: data, as: UTF8.self)) as String {
      case "ok": return
      case "active": throw Failure.active
      case "stale": throw Failure.stale
      default: throw Failure.conflict
      }
    }.value
  }
}

struct ServicePanel: View {
  var store: Store
  var testing: Bool
  @Local var unit: UnitState?
  @Local var rules: Rules?
  @Local var loading = true
  @Local var draft = RuleEdit()
  var available: [String] {
    ["codex", "claude", "pi", "agy"].filter { host in
      store.providers.contains { $0.id == host && $0.installed }
    }
  }
  var body: some View {
    Page(
      "Usługa na tym Macu",
      "Przyjmuje gotowe zadania do kolejki. Możesz zadawać pytania również bez usługi."
    ) {
      Card {
        HStack {
          Label("Stan usługi", systemImage: "network").font(.title3.bold())
          Spacer()
          Button("Sprawdź ponownie") { store.revision += 1 }
        }
        LabeledContent(
          "Połączenie",
          value: store.online ? "Działa · w kolejce \(store.queued)" : "Brak odpowiedzi")
        if loading && !testing {
          ProgressView().controlSize(.small)
        } else if let state = testing
          ? UnitState(installed: true, loaded: store.online, usesAlias: store.online) : unit
        {
          LabeledContent(
            "Start po zalogowaniu", value: state.installed ? "Skonfigurowany" : "Brak konfiguracji")
          LabeledContent(
            "Obsługa w tle przez macOS", value: state.loaded ? "Włączone" : "Wyłączone")
          HStack {
            ForEach(ServiceAction.allCases.filter { state.permits($0) }, id: \.self) { op in
              Button(op.rawValue + "…") {
                store.ask(op.rawValue + " usługę?", op.warning, op.rawValue) {
                  store.managingService = true
                  defer {
                    store.managingService = false
                    store.revision += 1
                  }
                  try await store.client.manage(op)
                  await store.ping()
                  store.message = "Zmieniono ustawienia usługi. Sprawdź stan połączenia."
                }
              }.disabled(store.busy || (op != .stop && store.online))
            }
            Button("Otwórz kolejkę") { store.navigate(.queue) }
          }
          if state.usesAlias {
            Hint(
              "Usługa korzysta ze sprawdzonego skrótu parley-service. Możesz ją uruchomić i zatrzymać. Parley nie obsługuje usuwania tego wariantu pliku startowego.",
              "link")
          }
          if store.online != state.loaded {
            Hint(
              "Połączenie i stan w macOS różnią się. Odczekaj chwilę i sprawdź ponownie. Usługa mogła zostać uruchomiona ręcznie.",
              "exclamationmark.triangle")
          }
        } else {
          Hint(Failure.admin.rawValue, "lock")
        }
      }
      if let list = testing
        ? Rules(
          entries: [
            Rule(
              project: "folder", name: "przeglad", folder: "/Projekty/Przewodnik", write: false,
              mcp: "none")
          ], revision: "") : rules
      {
        Card {
          Label("Dozwolone zadania", systemImage: "checklist").font(.title3.bold())
          if list.entries.isEmpty {
            Hint("Lista jest pusta. Dodaj zadanie, aby można je było wybierać w kolejce.")
          }
          ForEach(list.entries) { r in
            Divider()
            HStack {
              VStack(alignment: .leading, spacing: 4) {
                Text(r.project + " · " + r.name).fontWeight(.semibold)
                Text(r.folder).font(.callout).textSelection(.enabled)
                Text(
                  r.mcp == "none"
                    ? "Bez dostępu przez MCP"
                    : r.mcp == "read" ? "MCP może czytać wyniki" : "MCP może też zlecać pracę"
                ).foregroundStyle(.secondary)
              }
              Spacer()
              Tag(r.write ? "Zapis" : "Odczyt", r.write ? .orange : .ink)
              if editable {
                Button("Usuń…", role: .destructive) {
                  save(.remove(r.project, r.name), list.revision)
                }
              }
            }
          }
        }
        if editable {
          Card {
            Text("Dodaj zadanie do odczytu").font(.title3.bold())
            HStack {
              TextField("Nazwa projektu", text: $draft.project)
              TextField("Nazwa zadania", text: $draft.name)
            }.textFieldStyle(.roundedBorder)
            Hint(
              "Użyj liter bez polskich znaków, cyfr, łącznika lub podkreślenia, np. oferta i przeglad."
            )
            HStack {
              Button("Wybierz folder…") { store.pick { draft.folder = $0.path } }
              Text(draft.folder).lineLimit(1).truncationMode(.middle)
            }
            HStack {
              Picker("Program", selection: $draft.host) {
                ForEach(["codex", "claude", "pi", "agy"], id: \.self) {
                  Text($0.capitalized + (available.contains($0) ? "" : " · niedostępny")).tag($0)
                }
              }.onChange(of: draft.host) { draft.model = "" }
              Models(store: store, host: draft.host, value: $draft.model)
            }
            Editor(text: $draft.prompt, prompt: "Co ma sprawdzić asystent?", height: 72)
            Hint(
              "Bez prawa zapisu i bez dostępu przez MCP (połączenie z innymi programami). Treść zostanie zachowana na dysku."
            )
            if !available.contains(draft.host) {
              Hint("Wybierz dostępny program.")
            } else if let problem = draft.hint {
              Hint(problem)
            }
            Button("Dodaj zadanie…") { save(draft, list.revision) }.buttonStyle(Primary()).disabled(
              !draft.valid || store.busy || !available.contains(draft.host))
          }
        } else {
          Hint(
            "Aby zmienić listę, zatrzymaj usługę. Zmiany wymagają potwierdzenia stanu i pustej kolejki.",
            "lock")
        }
      } else if !loading {
        Hint(Failure.policy.rawValue, "lock")
      }
    }.task(id: store.revision) {
      guard !testing else { return }
      if draft.prompt.isEmpty && !available.contains(draft.host) {
        draft.host = available.first ?? "codex"
      }
      loading = true
      rules = nil
      unit = nil
      await store.ping()
      let state = try? await store.client.diagnose()
      guard !Task.isCancelled else { return }
      let current = try? await store.client.rules()
      guard !Task.isCancelled else { return }
      unit = state
      rules = current
      loading = false
    }
  }
  var editable: Bool { (testing || (!loading && unit?.loaded == false)) && !store.online }
  func save(_ edit: RuleEdit, _ revision: String) {
    let effect =
      edit.remove
      ? "Usuniesz możliwość zlecania tego zadania. Zachowane zlecenia mogą stracić dostęp do wyniku."
      : "\(edit.folder)\nProgram \(edit.host) uzyska dostęp do odczytu przy zleceniu. Dane mogą trafić do dostawcy, co może wiązać się z opłatami. Bez MCP."
    let scope =
      edit.folder == Client.home.path
      ? "Uwaga! Wybierasz cały folder domowy wraz z prywatnymi danymi.\n" : ""
    store.ask(
      edit.remove ? "Usunąć zadanie z listy?" : "Dodać do dozwolonych zadań?",
      scope
        + "\(edit.project) · \(edit.name)\n\(effect)\nPoprzedni plik zostanie zachowany jako prywatna kopia.",
      edit.remove ? "Usuń" : "Dodaj"
    ) {
      store.managingService = true
      defer {
        store.managingService = false
        store.revision += 1
      }
      try await store.client.changeRule(edit, revision: revision)
      if !edit.remove { draft = RuleEdit() }
      store.message = "Zapisano listę. Aby zlecić pracę, uruchom usługę i otwórz kolejkę."
    }
  }
}
