import SwiftUI

struct QueuePanel: View {
  @Bindable var store: Store
  var initial: String
  var testing: Bool
  @Local private var plans = [Plan]()
  @Local private var selected = ""

  @Local private var target = ""
  @Local private var events = [Record]()
  @Local private var cursor = 0
  @Local private var status = ""
  @Local private var results = [Record]()
  @Local private var history = [Record]()
  @Local private var policyError = false
  @Local private var terminal = false
  var plan: Plan? { plans.first { $0.id == selected } }
  var body: some View {
    VStack(alignment: .leading, spacing: 15) {
      if !store.online {
        Card {
          Label("Usługa niedostępna", systemImage: "bolt.slash").font(.headline)
          Text("Zachowane sesje i zdarzenia możesz czytać także bez połączenia.")
          Button("Diagnostyka") { store.navigate(.service) }
        }
      }
      if store.current == nil {
        Card {
          HStack {
            Text("Dozwolone zadania").font(.headline)
            Spacer()
            Tag("W kolejce  \(store.queued)")
          }
          if plans.isEmpty {
            Hint(
              policyError
                ? Failure.policy.rawValue
                : "Brak dozwolonych zadań.")
            Button("Zarządzaj usługą") { store.navigate(.service) }
          } else {
            Picker("Projekt i zadanie", selection: $selected) {
              ForEach(plans) { p in Text("\(p.project)  /  \(p.task)").tag(p.id) }
            }
            if let plan {
              Hint(
                plan.write
                  ? "Prowadzący może zmieniać pliki w folderze projektu."
                  : "Zespół ma pracować tylko w trybie odczytu.",
                plan.write ? "exclamationmark.triangle" : "eye")
              TextField("Klucz zgłoszenia", text: $store.submissionKey).accessibilityLabel(
                "Klucz zgłoszenia")
              if store.lastKey == store.submissionKey {
                Hint("Ten klucz był już użyty. Wybierz nowy, aby powtórzyć pracę.")
              }
              Hint(
                "Zachowaj ten klucz. Po utracie połączenia użyj go ponownie z tym samym zadaniem. Nowy klucz oznacza kolejną pracę."
              )
              HStack {
                Button("Kopiuj") {
                  NSPasteboard.general.clearContents()
                  NSPasteboard.general.setString(store.submissionKey, forType: .string)
                }
                Button("Nowy klucz") { store.submissionKey = UUID().uuidString }
                Spacer()
                Button("Zleć zadanie") { submit(plan, store.submissionKey) }.buttonStyle(Primary())
                  .disabled(!store.online || !Validation.id(store.submissionKey) || store.busy)
              }
            }
          }
        }
      }
      Card {
        HStack {
          Text("Stan i zdarzenia").font(.headline)
          Spacer()
          if !status.isEmpty { Tag(polish(status)) }
        }
        if target.isEmpty { Hint("Wybierz zadanie z listy albo wklej jego identyfikator.") }
        TextField("ID zadania lub zespołu", text: $target).textFieldStyle(.roundedBorder)
          .onChange(of: target) {
            status = ""
            cursor = 0
            events = []
            results = []
            terminal = false
          }
        ViewThatFits {
          HStack { actions }
          VStack(alignment: .leading) { actions }
        }.disabled(!Validation.id(target) || store.busy)
        if status == "uncertain" {
          Hint(
            "Sprawdź skutki w folderze przed ponownym zleceniem pracy.", "exclamationmark.triangle")
        }
        if status == "needs_decision" {
          Hint("Kolejka nie zatwierdza próśb. W rozmowie interaktywnej odpowiedz w jej oknie.")
        }
        if !results.isEmpty {
          ForEach(results.indices, id: \.self) { i in
            BodyText(results[i].s("agent"), results[i].s("answer"))
          }
        }
        if !events.isEmpty {
          Text(
            "Pobrano \(events.count) zdarzeń · \(terminal ? "Koniec zadania":"Można pobrać kolejne zdarzenia")"
          ).foregroundStyle(.secondary)
          ForEach(events.indices.reversed(), id: \.self) { i in
            let e = events[i]
            Text(
              "#\(e.n("seq"))  \(dateText(e.n("ts_ms")))   ·   \(polish(e.s("status")))   ·   \(e.s("id"))"
            ).textSelection(.enabled)
          }
        }
      }
      if store.current == nil {
        Card {
          Button("Pokaż ostatnie zadania usługi") {
            store.perform { history = try await store.client.run(.history, Client.home) }
          }.disabled(!store.online)
          ForEach(history.indices, id: \.self) { i in
            let h = history[i]
            Button(
              "\(h.s("id"))   ·   \(polish(h.s("status")))   ·   \(dateText(h.n("updated_ms")))"
            ) { target = h.s("id") }
          }
        }
      }
    }
    .task(id: store.revision) {
      if target.isEmpty { target = initial }
      if testing && store.current == nil {
        plans = [Plan(project: "Przewodnik", task: "przeglad", revision: "fixture", write: false)]
        selected = plans[0].id
      }
      if !testing && store.current == nil {
        if store.online { history = (try? await store.client.run(.history, Client.home)) ?? [] }
        do {
          plans = try await store.client.plans()
          policyError = false
          if plan == nil { selected = plans.first?.id ?? "" }
        } catch {
          policyError = true
          plans = []
        }
      }
    }
  }
  @ViewBuilder var actions: some View {
    Button("Stan") { lookup(.status, target) }.disabled(!store.online)
    Button(cursor == 0 ? "Zdarzenia" : "Kolejne zdarzenia") {
      let id = target
      let from = cursor
      store.perform {
        let row = try await store.client.run(.events(id, from), Client.home).first
        guard let row, id == target, from == cursor else { return }
        cursor = row.n("cursor")
        events += row.rows("events")
        terminal = row.b("terminal")
        status = row.s("status")
      }
    }
    Button("Wynik") { lookup(.result, target) }.disabled(!store.online)
    Button("Anuluj zadanie", role: .destructive) {
      let id = target
      store.ask(
        "Anulować zadanie \(id)?",
        "Zatrzymanie może potrwać i nie cofnie wcześniejszych zmian. Sprawdź później stan zadania.",
        "Anuluj zadanie"
      ) {
        let row = try await store.client.run(.job(.cancel, id), Client.home).first
        if target == id { status = row?.s("status") ?? "" }
        store.revision += 1
      }
    }.disabled(!store.online)
  }
  func lookup(_ op: JobAction, _ id: String) {
    store.perform {
      let rows = try await store.client.run(.job(op, id), Client.home)
      guard target == id else { return }
      if op == .result {
        results = rows
        if rows.isEmpty { store.message = "Brak odpowiedzi wykonawcy." }
      } else {
        status = rows.first?.s("status") ?? ""
      }
    }
  }
  func submit(_ plan: Plan, _ token: String) {
    store.ask(
      "Zlecić \(plan.task) w projekcie \(plan.project)?",
      "\(plan.write ? "Zadanie może zapisywać pliki.":"Zadanie tylko do odczytu.") Usługa sprawdzi aktualne zasady. Dane mogą trafić do dostawców i naliczyć opłaty.\nKlucz zgłoszenia  \(token)",
      "Zleć"
    ) {
      guard try await store.client.plans().contains(plan) else { throw Failure.policy }
      let info = try await store.client.run(.submit(plan.project, plan.task, token), Client.home)
      guard let id = info.first?.s("id"), Validation.id(id) else { throw Failure.response }
      target = id
      store.jobID = id
      store.lastKey = token
      store.message = "Przyjęto zgłoszenie \(id). Zachowaj jego klucz."
      store.revision += 1
    }
  }
}
