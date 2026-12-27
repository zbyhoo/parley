import SwiftUI

struct Tools: View {
  @Bindable var store: Store
  var testing: Bool
  @Local var rows = [Record]()
  @Local var search = ""
  @Local var pending = false
  @Local var screens = [String]()
  @Local var serviceFile = false
  @Local var screenProgram = false
  @Local var notify = ""
  @Local var memory = Record([:])
  @Local var logPath = ""
  var dir: URL { store.folder ?? Client.home }
  var body: some View {
    Page(store.area.rawValue) {
      if store.area.project { Card { Folder(store: store) } }
      if pending { ProgressView() }
      switch store.area {
      case .settings: settings
      case .memory: MemoryTools(store: store, info: memory, dir: dir)
      case .stats, .logs: reports
      case .background: background
      case .schedule: Schedule(store: store, dir: dir, rows: rows)
      default: EmptyView()
      }
    }.task(id: store.revision) { if !testing { await load() } }
  }
  func load() async {
    pending = true
    defer { pending = false }
    rows = []
    logPath = ""
    do {
      switch store.area {
      case .settings:
        (serviceFile, screenProgram) = await Task.detached {
          (
            FileManager.default.fileExists(
              atPath: Client.home.appendingPathComponent(
                "Library/LaunchAgents/org.parley.runtime.plist"
              ).path), FileManager.default.isExecutableFile(atPath: "/usr/bin/screen")
          )
        }.value
        if store.folder != nil { notify = try await store.client.text(.notify(.status), dir) }
      case .stats: rows = try await store.client.run(.stats, dir)
      case .logs: rows = try await store.client.run(.logs(store.logID, store.logAgent), dir)
      case .memory: memory = try await store.client.run(.memory(.status), dir).first ?? Record([:])
      case .background:
        screens = try await store.client.text(.ps, dir).components(separatedBy: .newlines).filter {
          $0.contains("  ")
        }
      case .schedule: rows = try await store.client.run(.schedule(.list), dir)
      default: break
      }
    } catch { if !Task.isCancelled { store.fail(error) } }
  }
  var settings: some View {
    Group {
      Card {
        Label("Połączenie z Parley", systemImage: "network").font(.title3.bold())
        LabeledContent("Program", value: store.version.isEmpty ? "Nie znaleziono" : store.version)
        Text(Client.executable).font(.callout).textSelection(.enabled)
        LabeledContent(
          "Usługa użytkownika",
          value: store.online ? "Działa · \(store.queued) w kolejce" : "Niedostępna")
        LabeledContent(
          "Uruchamianie po zalogowaniu",
          value: serviceFile ? "Znaleziono plik usługi" : "Nie znaleziono pliku usługi")
        LabeledContent("Obsługa tła", value: screenProgram ? "Dostępna" : "Sprawdź GNU Screen")
        Button("Zarządzaj usługą") { store.navigate(.service) }
        Button("Sprawdź ponownie") {
          store.perform {
            await store.bootstrap()
            store.revision += 1
          }
        }
        Hint(
          "Test połączenia sprawdza gniazdo i wersję protokołu. Sam plik usługi nie potwierdza jej działania. Przy braku połączenia sprawdź konfigurację z administratorem."
        )
      }
      Card {
        Text("Powiadomienia projektu").font(.headline)
        Folder(store: store)
        if store.folder != nil {
          Text(notify.hasSuffix(" on") ? "Włączone" : "Wyłączone")
          HStack {
            Button("Włącz") {
              store.mutate(
                .notify(.on), "Włączyć powiadomienia?",
                "Na ekranie pojawi się nazwa folderu, agenta i stan pracy.", "Włącz")
            }
            Button("Wyłącz") {
              store.mutate(
                .notify(.off), "Wyłączyć powiadomienia?",
                "Przestaniesz otrzymywać informacje z tego projektu.", "Wyłącz")
            }
          }
          Hint("Zależą od zgód macOS na powiadomienia. Nie zawierają treści rozmów.")
        }
      }
      Card {
        Text("Domyślne opcje nowych rozmów").font(.headline)
        Toggle("Pomiń pamięć i inne zespoły", isOn: $store.privacy)
        Toggle("Kontynuuj w tle", isOn: $store.background)
        Hint("Opcje dotyczą bieżącego uruchomienia aplikacji. Kolory są zgodne z wyglądem macOS.")
      }
    }
  }
  var background: some View {
    Group {
      Hint("Rozmowa odłączona od okna może nadal pracować. Odłączenie nie zatrzymuje zadania.")
      if screens.isEmpty && !pending {
        Blank(
          "Brak sesji w tle", "Przy nowym zadaniu zaznacz kontynuowanie po zamknięciu aplikacji.",
          "moon.stars")
      }
      ForEach(screens, id: \.self) { line in
        let id = String(line.prefix(while: { $0 != " " }))
        let detached = line.contains("Detached")
        Card {
          HStack {
            Text(id == "schedule" ? "Harmonogram" : id).font(.headline)
            Tag(detached ? "W tle" : "Podłączona")
          }
          if id != "schedule" {
            HStack {
              Button("Otwórz rozmowę") {
                store.ask(
                  "Połączyć z \(id)?", "Zobaczysz prywatną treść rozmowy w folderze \(dir.path).",
                  "Otwórz"
                ) {
                  try await store.launch(.control(.attach, id), id, at: dir, attach: id)
                }
              }.disabled(!detached)
              Button("Odłącz") {
                store.mutate(
                  .control(.detach, id), "Odłączyć rozmowę?", "Odłączysz bieżące okno tej sesji.",
                  "Odłącz")
              }.disabled(detached)
              Button("Zatrzymaj", role: .destructive) {
                store.mutate(
                  .control(.stop, id), "Zatrzymać \(id)?",
                  "Operacja przerywa pracę bez cofania zmian.", "Zatrzymaj")
              }
            }
          } else {
            Button("Otwórz harmonogram") { store.navigate(.schedule) }
          }
        }
      }
    }
  }
  var reports: some View {
    let logs = store.area == .logs
    let peak = max(1, rows.map { $0.n("total") }.max() ?? 1)
    return Group {
      if logs {
        Card {
          HStack {
            TextField("ID sesji lub ostatnia", text: $store.logID)
            TextField("Nazwa agenta", text: $store.logAgent)
            Button("Pokaż") {
              store.error = ""
              store.revision += 1
            }
            Button("Ścieżka") {
              store.perform {
                logPath = try await store.client.text(.logs(store.logID, "", true), dir)
              }
            }
          }
          BodyText("Plik dziennika", logPath)
          Hint(
            "Dziennik opisuje zdarzenia. Treść zadań i odpowiedzi znajdziesz w Historii, jeśli została zachowana."
          )
        }
      } else {
        Hint(
          "Podsumowanie zakończonych procesów z dzienników tego projektu. Tokeny nie określają ceny."
        )
      }
      TextField("Filtruj wyniki", text: $search).textFieldStyle(.roundedBorder)
      if rows.isEmpty && !pending { Blank("Brak wpisów", "Sprawdź wybrany projekt lub filtry.") }
      LazyVStack(alignment: .leading, spacing: 10) {
        ForEach(rows.indices, id: \.self) { i in
          let r = rows[i]
          if search.isEmpty
            || r.fields.values.contains(where: { $0.localizedCaseInsensitiveContains(search) })
          {
            if logs {
              LogLine(row: r)
            } else {
              Card {
                Text("\(r.s("backend")) · \(r.s("model")) · \(r.s("effort"))").font(.headline)
                ProgressView(value: Double(r.n("total")), total: Double(peak)).accessibilityLabel(
                  "Tokeny względem największej sumy")
                Text(
                  "Tokeny  \(number(r.n("total")))    ·    Wejście  \(number(r.n("input")))    ·    Z pamięci  \(number(r.n("cached")))    ·    Wyjście  \(number(r.n("output")))"
                )
                Text(
                  "Tury  \(r.n("turns"))    ·    Udane  \(r.n("done"))    ·    Błędy  \(r.n("failed"))    ·    Przerwane  \(r.n("interrupted"))    ·    Limit  \(r.n("timeout"))"
                )
                Text(
                  "Raporty  \(r.n("reported"))    ·    Narzędzia  \(r.n("tools"))    ·    Średni czas  \(r.n("mean_ms")) ms"
                ).foregroundStyle(.secondary)
              }
            }
          }
        }
      }
    }
  }
}
struct LogLine: View {
  var row: Record
  func field(_ key: String) -> String {
    [
      "agent": "Asystent", "team_id": "Zespół", "backend": "Program", "model": "Model",
      "role": "Rola", "parent": "Opiekun", "permissions": "Uprawnienia", "status": "Stan",
      "event": "Zdarzenie", "ts_ms": "Czas", "effort": "Poziom wysiłku", "duration_ms": "Czas w ms",
      "task": "Zadanie", "exit_code": "Kod zakończenia", "name": "Nazwa", "reason": "Powód",
      "coordinator": "Prowadzący",
    ][key] ?? key
  }
  var body: some View {
    let title =
      [
        "turn_finished": "Koniec tury", "turn_started": "Start tury",
        "agent_created": "Dodanie agenta", "agent_updated": "Zmiana profilu",
        "team_started": "Uruchomienie zespołu", "team_closed": "Zamknięcie zespołu",
        "approval_requested": "Prośba o zgodę", "agent_removed": "Usunięcie agenta",
        "message": "Wiadomość", "agent_restored": "Przywrócenie agenta",
        "update_scheduled": "Zaplanowana zmiana",
      ][row.s("event")] ?? row.s("event")
    DisclosureGroup {
      VStack(alignment: .leading) {
        ForEach(row.fields.keys.sorted(), id: \.self) { k in
          if k != "event" && k != "ts_ms" {
            Text("\(field(k))   \(k=="status" ? polish(row.s(k)):row.s(k))").textSelection(.enabled)
          }
        }
        if !row.sub("usage").fields.isEmpty { Text("Tokeny   \(row.sub("usage").s("total"))") }
        ForEach(row.sub("changes").children.keys.sorted(), id: \.self) { k in
          let change = row.sub("changes").sub(k)
          Text("\(field(k))   \(change.s("from")) → \(change.s("to"))")
        }
      }.frame(maxWidth: .infinity, alignment: .leading)
    } label: {
      HStack {
        Text(title).fontWeight(.medium)
        Text(row.s("agent"))
        Spacer()
        Text(dateText(row.n("ts_ms"))).foregroundStyle(.secondary)
      }
    }.padding(12).background(Color.panel, in: .rect(cornerRadius: 10))
  }
}
