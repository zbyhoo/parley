import SwiftUI

enum Sharing: String, CaseIterable {
  case local = "Tylko dla mnie"
  case pi = "Lokalni asystenci Pi"
  case all = "Wszyscy asystenci"
  var flag: String {
    switch self {
    case .local: "--local-only"
    case .pi: "--share-local"
    case .all: "--share"
    }
  }
  var warning: String {
    switch self {
    case .local: "Bez udostępniania wyników wyszukiwania podagentom."
    case .pi:
      "Fragmenty historii będą dostępne podagentom Pi z LM Studio. Ich odpowiedzi mogą trafić do prowadzącego i dalej do innego dostawcy."
    case .all:
      "Fragmenty historii mogą trafić do podagentów i zewnętrznych dostawców. Późniejsze wyłączenie nie cofnie przekazania danych."
    }
  }
}

enum Access: String, CaseIterable {
  case standard = "Ustawienia programu"
  case codexRead = "Codex · tylko odczyt"
  case codexEdit = "Codex · zapis w projekcie"
  case claudeDefault = "Claude · zwykłe pytania o zgodę"
  case claudePlan = "Claude · planowanie"
  func arguments(_ host: String, team: Bool) throws -> [String] {
    let flags: [String]
    switch (host, self) {
    case ("codex", .codexRead), ("codex", .codexEdit):
      guard team || self == .codexRead else { throw Failure.invalid }
      flags = [
        "--sandbox", self == .codexEdit ? "workspace-write" : "read-only", "--ask-for-approval",
        "on-request",
      ]
    case ("claude", .claudeDefault), ("claude", .claudePlan):
      flags = ["--permission-mode", self == .claudePlan ? "plan" : "default"]
    case ("pi", .standard), ("claude", .standard), ("codex", .standard): flags = []
    default: throw Failure.invalid
    }
    return flags + (team ? ["--team-write"] : [])
  }
}

struct ResumeOptions: View {
  var store: Store, id: String
  @Local var write = false
  @Local var privacy = false
  var body: some View {
    Button("Wznów zespół") {
      store.openTask(resume: id, resumeWrite: write, resumePrivate: privacy)
      write = false
    }
    Toggle("Pomiń pamięć", isOn: $privacy)
    if write {
      Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange)
        .accessibilityLabel("Możliwe zmiany plików")
    }
    Toggle("Zapis zespołu", isOn: $write).help(
      "Zezwól zespołowi na zmiany plików podczas tej sesji.")
  }
}

struct AccessForm: View {
  @Bindable var store: Store
  var body: some View {
    if store.host != "pi" {
      Picker("Uprawnienia prowadzącego", selection: $store.access) {
        ForEach(
          Access.allCases.filter { (try? $0.arguments(store.host, team: true)) != nil }, id: \.self
        ) { Text($0.rawValue).tag($0) }
      }
    }
    Toggle("Zezwól zespołowi na zmiany plików w tej sesji", isOn: $store.teamWrite)
    if store.access == .standard {
      Hint("Własne ustawienia programu mogą zezwalać na zmiany bez dodatkowego pytania.")
    }
    if store.access == .codexEdit {
      Hint(
        "Parley łączy zapis w projekcie z prawem zapisu zespołu. Zaznacz zgodę powyżej albo wybierz tylko odczyt.",
        "exclamationmark.triangle")
    } else {
      Hint(
        "Uprawnienia prowadzącego i zespołu są osobne. Zapis zespołu może zmienić pliki również przy ograniczeniach prowadzącego."
      )
    }
  }
}
