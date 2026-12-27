import Foundation

struct Query: Codable, Equatable, Sendable {
  var history: Bool
  var selection: String?
  var person: String?
  var folder: String?
}
struct Usage: Codable, Sendable {
  var input, output, cached, total: Int
}
struct Sample: Codable, Sendable {
  var bucket, tools, total, output, reportMS: Int
  enum CodingKeys: String, CodingKey {
    case bucket, tools, total, output
    case reportMS = "report_ms"
  }
}
struct Person: Codable, Identifiable, Sendable {
  var id, name, role, cli, model, state, action: String
  var parent, effort: String?
  var total, turn: Usage?
  var duration, work, last, exit, tools, delta: Int?
  var repeats: Int
  var samples: [Sample]
}
struct Note: Codable, Sendable {
  var ms: Int
  var text: String
}
struct AgentContent: Codable, Sendable {
  var task, answer, error, question: String
  var notes: [Note]
  var limits: [String]
}
struct Job: Codable, Identifiable, Sendable {
  var id, status: String
  var ms: Int
}
struct Session: Codable, Identifiable, Sendable {
  var key, session, project, alias, host, source, status, state: String
  var start, updated, turns, failures: Int
  var count, hostPID: Int?
  var live, active, queue: Bool
  var jobs: [Job]
  var id: String { key + ":" + session }
  var title: String { [project, alias, key].first { !$0.isEmpty } ?? session }
  func matches(_ text: String) -> Bool {
    text.isEmpty
      || [project, alias, key, session, host, source, state, status, polish(status)].contains {
        $0.localizedCaseInsensitiveContains(text)
      }
      || jobs.contains {
        $0.id.localizedCaseInsensitiveContains(text)
          || polish($0.status).localizedCaseInsensitiveContains(text)
      }
  }
}
struct Snapshot: Codable, Sendable {
  var rows: [Session] = []
  var people: [Person] = []
  var incomplete = false
  var partial: Bool?
  var content: AgentContent?
  var resume, projectKey: String?
}
struct Plan: Codable, Identifiable, Sendable, Equatable {
  var project, task, revision: String
  var write: Bool
  var id: String { project + "/" + task }
}
struct Provider: Identifiable, Sendable {
  let id: String
  let installed, coordinator: Bool
  let models, efforts: [String]
  let source, preferred: String
}

func polish(_ s: String) -> String {
  [
    "active": "Aktywna", "awaiting_prompt": "Czeka na zadanie", "team_closed": "Zakończona",
    "unknown": "Brak potwierdzenia", "queued": "W kolejce", "launching": "Uruchamianie",
    "running": "W toku", "done": "Gotowe", "failed": "Błąd", "interrupted": "Przerwano",
    "limit": "Limit", "cancelled": "Anulowano", "cancelling": "Trwa anulowanie",
    "coordinator_finished": "Koniec tury", "awaiting_coordinator": "Czeka na prowadzącego",
    "idle": "Brak aktywności", "denied": "Odmowa", "uncertain": "Sprawdź skutki",
    "needs_decision": "Potrzebna decyzja", "needs_confirmation": "Potrzebna zgoda",
    "superseded": "Zastąpiono", "paused": "Wstrzymano", "stopped": "Zatrzymano",
    "timeout": "Minął czas", "waiting": "Czeka", "": "Brak wyniku",
  ][s] ?? s
}

// CLI responses differ by operation. Keep arbitrary JSON away from actions and views.
struct Record: Sendable {
  var fields = [String: String]()
  var children = [String: [Record]]()
  init(_ raw: [String: Any]) {
    for (k, v) in raw {
      if let s = v as? String {
        fields[k] = s
      } else if let n = v as? NSNumber {
        fields[k] = n.stringValue
      } else if let items = v as? [[String: Any]] {
        children[k] = items.map(Record.init)
      } else if let item = v as? [String: Any] {
        children[k] = [Record(item)]
      }
    }
  }
  func s(_ k: String) -> String { fields[k] ?? "" }
  func n(_ k: String) -> Int { Int(s(k)) ?? 0 }
  func b(_ k: String) -> Bool { s(k) == "1" }
  func rows(_ k: String) -> [Record] { children[k] ?? [] }
  func sub(_ k: String) -> Record { rows(k).first ?? Record([:]) }
}

enum Failure: String, Error {
  case active =
    "Usługa ma aktywne zadania lub nie można potwierdzić, że kolejka jest pusta. Sprawdź Kolejkę."
  case trust =
    "Codex nie rozpoznaje tego folderu jako zaufanego. W trybie pytań może wymagać projektu Git. Wybierz innego prowadzącego lub otwórz rozmowę, żeby samodzielnie sprawdzić prośbę o zaufanie. Pytanie pozostaje w szkicu."
  case cancelled = "Przerwano. Możesz wysłać pytanie ponownie."
  case provider =
    "Nie udało się uzyskać odpowiedzi. Sprawdź dostęp do modelu i uprawnienia programu."
  case admin =
    "Nie można potwierdzić stanu usługi. Sprawdź uprawnienia, wersję programu i plik uruchamiania. Odśwież widok przed kolejną próbą."
  case stale = "Lista zmieniła się od ostatniego odczytu. Sprawdź aktualne zadania i ponów zmianę."
  case conflict =
    "Nie potwierdzono zapisu reguły. Sprawdź, czy nazwa jest wolna i czy folder pasuje do projektu. Jeśli lista zniknęła, sprawdź kopie w katalogu usługi."
  case changed = "Ekran rozmowy się zmienił. Sprawdź bieżący wybór i spróbuj ponownie."
  case cli =
    "Potrzebny jest Parley 0.17.0 w /opt/homebrew/bin. Sprawdź też, czy folder wciąż istnieje."
  case invalid = "Sprawdź pola. Nazwy i identyfikatory nie mogą być opcjami programu."
  case operation = "Operacja się nie powiodła. Sprawdź folder, identyfikator i uprawnienia."
  case offline = "Brak połączenia z usługą. Sprawdź jej stan w Ustawieniach."
  case response = "Brak danych albo odpowiedź w nieznanym formacie."
  case limit = "Przekroczono czas lub rozmiar odpowiedzi. Przed ponowieniem sprawdź stan zadania."
  case policy = "Nie ma dostępnej listy zadań. Sprawdź zasady usługi i prawa dostępu do pliku."
  case terminal = "Nie udało się otworzyć rozmowy. Sprawdź folder i dostępność prowadzącego."
}
enum Validation {
  static func id(_ value: String) -> Bool {
    value.wholeMatch(of: /[a-zA-Z0-9_][a-zA-Z0-9_-]{0,127}/) != nil
  }
  static func model(_ value: String) -> Bool {
    value.wholeMatch(of: /[A-Za-z0-9][A-Za-z0-9_.:@+\/\[\]-]{0,159}/) != nil
      && !value.contains("..")
  }
  static func message(_ text: String) -> Bool {
    guard !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
      text.utf8.count <= 64000,
      text.unicodeScalars.allSatisfy({ $0 == "\n" || !CharacterSet.controlCharacters.contains($0) })
    else { return false }
    return text.components(separatedBy: .newlines).allSatisfy {
      let line = $0.trimmingCharacters(in: .whitespaces)
      return !line.hasPrefix("!") && !line.hasPrefix("/") && !line.hasPrefix(">")
    }
  }
}

enum Control: String { case attach, detach, stop }
enum JobAction: String { case status, cancel, result }
enum NotifySetting: String { case on, off, status }
enum Periodic: String { case start, stop, list, run }
enum Memory: String {
  case status, recent, search, context, read, forget, clear, disable, index, link, unlink
}
enum Command {
  case enableMemory(Sharing, Bool)
  case version
  case models(Bool)
  case chat(String, String, Bool, Bool, Access = .standard, Bool = false)
  case resume(String, Bool, Bool = false, Bool = false)
  case demo(String)
  case ps
  case control(Control, String)
  case monitor(Bool)
  case projectMonitor(String)
  case ping, dryRun, history
  case job(JobAction, String)
  case submit(String, String, String)
  case events(String, Int)
  case memory(Memory, String = "")
  case stats
  case logs(String, String, Bool = false)
  case notify(NotifySetting)
  case schedule(Periodic)
  case add(String, String, String, String)
  case remove(String)
  case result(String)

  func arguments() throws -> [String] {
    func checked(_ x: String) throws -> String {
      guard Validation.id(x) else { throw Failure.invalid }
      return x
    }
    let args: [String]
    switch self {
    case .enableMemory(let sharing, let semantic):
      args = ["memory", "enable", sharing.flag, semantic ? "--semantic" : "--no-semantic"]
    case .version: args = ["--version"]
    case .models(let refresh): args = ["models", "--json"] + (refresh ? ["--refresh"] : [])
    case .chat(let host, let model, let privacy, let bg, let access, let team):
      guard ["codex", "claude", "pi"].contains(host), model.isEmpty || Validation.model(model)
      else { throw Failure.invalid }
      var a = [host, "--no-monitor"]
      if privacy { a.append("--private") }
      if bg { a.append("--background") }
      if !model.isEmpty { a += ["--model", model] }
      args = a + (try access.arguments(host, team: team))
    case .demo(let model):
      guard model.isEmpty || Validation.model(model) else { throw Failure.invalid }
      args = ["demo"] + (model.isEmpty ? [] : [model])
    case .resume(let id, let bg, let team, let privacy):
      args =
        ["resume", try checked(id), "--no-monitor"] + (bg ? ["--background"] : [])
        + (team ? ["--team-write"] : []) + (privacy ? ["--private"] : [])
    case .ps: args = ["ps"]
    case .control(let action, let id): args = [action.rawValue, try checked(id)]
    case .projectMonitor(let key): args = ["monitor", "--history", "--project", try checked(key)]
    case .monitor(let local): args = local ? ["monitor", "--local"] : ["monitor", "--history"]
    case .ping: args = ["service", "status"]
    case .dryRun: args = ["service", "status", "--dry-run"]
    case .history: args = ["service", "history"]
    case .job(let op, let id): args = ["service", op.rawValue, try checked(id)]
    case .submit(let p, let t, let key):
      args = ["service", "submit", try checked(p), try checked(t), try checked(key)]
    case .events(let id, let cursor):
      guard cursor >= 0 else { throw Failure.invalid }
      args = [
        "wait", "--json", "--id", try checked(id), "--cursor", String(cursor), "--timeout", "0",
      ]
    case .stats: args = ["stats", "--json"]
    case .logs(let id, let agent, let path):
      var a = ["logs"]
      if !id.isEmpty { a.append(try checked(id)) }
      if !agent.isEmpty && !path {
        guard agent.wholeMatch(of: /[A-Za-z0-9_.-]+/) != nil && !agent.hasPrefix("-") else {
          throw Failure.invalid
        }
        a += ["--agent", agent]
      }
      args = a + [path ? "--path" : "--json"]
    case .memory(let op, let arg):
      var a = ["memory", op.rawValue]
      switch op {
      case .forget, .unlink: a.append(try checked(arg))
      case .link:
        guard arg.hasPrefix("/") else { throw Failure.invalid }
        a.append(arg)
      case .clear: a.append("--yes")
      case .search:
        guard !arg.isEmpty && !arg.hasPrefix("-") else { throw Failure.invalid }
        a.append(arg)
      case .read, .context:
        guard arg.wholeMatch(of: /([a-f0-9]{16}:)?[0-9]+/) != nil else { throw Failure.invalid }
        a.append(arg)
      default: break
      }
      args = a
    case .notify(let op): args = ["notify", op.rawValue]
    case .schedule(let op): args = ["schedule", op.rawValue]
    case .result(let id): args = ["schedule", "result", try checked(id)]
    case .remove(let id): args = ["schedule", "remove", try checked(id)]
    case .add(let period, let host, let model, let text):
      guard period.wholeMatch(of: /[1-9][0-9]{0,7}[mhd]/) != nil,
        ["codex", "claude", "pi", "agy"].contains(host), Validation.model(model),
        Validation.message(text), !text.hasPrefix("-")
      else { throw Failure.invalid }
      args = ["schedule", "add", period, host, model, text]
    }
    guard !args.contains(where: { $0.utf8.contains(0) }) else { throw Failure.invalid }
    return args
  }
}
