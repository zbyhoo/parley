import SwiftUI

struct Monitor: View {
  @Bindable var store: Store
  var testing: Bool
  var rows: [Session] {
    store.snapshot.rows.filter { r in
      (store.area != .queue || r.queue)
        && (!store.onlyProject || r.key == store.snapshot.projectKey) && r.matches(store.filter)
    }
  }
  var body: some View {
    HStack(spacing: 0) {
      VStack(alignment: .leading, spacing: 10) {
        TextField("Projekt, stan lub ID", text: $store.filter).textFieldStyle(.roundedBorder)
          .accessibilityLabel("Szukaj sesji")
        if store.folder != nil { Toggle("Tylko wybrany folder", isOn: $store.onlyProject) }
        if store.snapshot.incomplete {
          Hint("Część źródeł jest niedostępna.", "exclamationmark.triangle")
        }
        if store.area == .queue {
          Button("Zleć lub sprawdź zadanie") {
            store.selection = nil
            store.person = nil
          }.controlSize(.large)
        }
        let list = rows
        Text("\(list.count) sesji").font(.callout).foregroundStyle(.secondary)
        ScrollView {
          LazyVStack(spacing: 6) {
            ForEach(list) { row in
              Button {
                store.person = nil
                store.snapshot.content = nil
                store.snapshot.people = []
                store.snapshot.resume = nil
                store.selection = row.id
                store.revision += 1
              } label: {
                VStack(alignment: .leading, spacing: 6) {
                  HStack {
                    Image(systemName: row.queue ? "tray" : row.live ? "waveform" : "clock")
                      .foregroundStyle(Color.ink)
                    Text(row.title).font(.headline).lineLimit(1)
                    Spacer()
                    if let n = row.count { Label("\(n)", systemImage: "person.2").font(.caption) }
                  }
                  Text("\(row.host) · \(row.session)").font(.callout).lineLimit(1).foregroundStyle(
                    .secondary)
                  Text(polish(row.status)).font(.callout.weight(.medium)).foregroundStyle(
                    row.status == "needs_decision" ? Color.orange : Color.ink)
                  Text(dateText(row.updated)).font(.caption).foregroundStyle(.secondary)
                }.padding(11).frame(maxWidth: .infinity, alignment: .leading).background(
                  row.id == store.selection ? Color.ink.opacity(0.13) : Color.panel,
                  in: .rect(cornerRadius: 10)
                ).contentShape(Rectangle())
              }.buttonStyle(.plain).accessibilityAddTraits(
                row.id == store.selection ? .isSelected : [])
            }
          }
        }
        if store.area != .queue {
          Button("Pełne operacje na żywo") { store.monitor(false) }.help(
            "Otwórz chroniony monitor zainstalowanego Parley")
          if store.folder != nil { Button("Monitor tego folderu") { store.monitor(true) } }
        }
      }.padding(13).frame(width: 248).background(Color.panel.opacity(0.38))
      Divider()
      if let row = store.current {
        ScrollView {
          VStack(alignment: .leading, spacing: 15) {
            SessionPanel(store: store, row: row)
            if row.queue || !row.jobs.isEmpty {
              QueuePanel(
                store: store, initial: row.queue ? row.session : row.jobs.last?.id ?? "",
                testing: testing
              ).id(row.id)
            }
          }.padding(20)
        }.id(row.id)
      } else if store.area == .queue {
        Page("Zlecenia usługi", "Usługa wykonuje po kolei zadania dopuszczone na tym Macu.") {
          QueuePanel(store: store, initial: store.jobID, testing: testing)
        }
      } else if store.snapshot.rows.isEmpty {
        Blank(
          "Brak sesji w tym widoku",
          "Otwórz nowe zadanie lub sprawdź Historię. Monitor nie uruchamia modeli.",
          "waveform.path.ecg")
      } else {
        Blank(
          "Wybierz sesję",
          "Po wybraniu sesji zobaczysz zespół. Kliknij osobę, aby otworzyć jej zadanie, wyniki i operacje.",
          "person.2")
      }
    }
    .onChange(of: store.filter) { clearHidden() }.onChange(of: store.onlyProject) { clearHidden() }
  }
  func clearHidden() {
    if !rows.contains(where: { $0.id == store.selection }) {
      store.selection = nil
      store.person = nil
    }
  }
}
struct SessionPanel: View {
  @Bindable var store: Store
  let row: Session
  var local: Bool { store.snapshot.projectKey == row.key }
  var people: [Person] { store.snapshot.people }
  var tree: [(Person, Int)] {
    var result = [(Person, Int)]()
    var seen = Set<String>()
    func add(_ a: Person, _ level: Int) {
      guard seen.insert(a.id).inserted else { return }
      result.append((a, level))
      if level < 20 { for p in people where p.parent == a.name { add(p, level + 1) } }
    }
    for p in people where p.id.hasPrefix("coordinator:") { add(p, 0) }
    for p in people where p.parent == nil {
      add(p, p.id.hasPrefix("service:") || row.host == "service" ? 0 : 1)
    }
    for p in people { add(p, 0) }
    return result
  }
  var body: some View {
    VStack(alignment: .leading, spacing: 7) {
      HStack {
        Text(row.title).font(.title.bold())
        Spacer()
        Tag(polish(row.status))
      }
      Text("\(row.source.capitalized) · \(row.host) · \(row.session)").foregroundStyle(.secondary)
        .textSelection(.enabled)
      DisclosureGroup("Dane sesji i zadania") {
        VStack(alignment: .leading, spacing: 6) {
          Text("Klucz projektu  \(row.key)  ·  \(row.state)")
          Text("Początek  \(dateText(row.start))")
          Text("Zmiana  \(dateText(row.updated))")
          Text("Tury agentów  \(row.turns)  ·  Bez sukcesu  \(row.failures)")
          ForEach(row.jobs.reversed()) { job in
            Button("\(job.id) · \(polish(job.status)) · \(dateText(job.ms))") {
              store.jobID = job.id
              store.navigate(.queue)
              store.selection = nil
              store.person = nil
            }
          }
        }.frame(maxWidth: .infinity, alignment: .leading).textSelection(.enabled)
      }
    }
    if let c = store.conversation(for: row) {
      Button("Otwórz tę rozmowę") {
        store.conversation = c.id
        store.navigate(.chat)
      }.buttonStyle(Primary())
    }
    if !row.queue {
      if local {
        HStack {
          if let resume = store.snapshot.resume, !row.live {
            ViewThatFits {
              HStack { ResumeOptions(store: store, id: resume).id(resume) }
              VStack(alignment: .leading) { ResumeOptions(store: store, id: resume).id(resume) }
            }
            Toggle("W tle", isOn: $store.background)
          }
          Button("Dziennik") {
            store.logID = row.session
            store.logAgent = ""
            store.navigate(.logs)
          }
          if row.live { Button("Sesje w tle") { store.navigate(.background) } }
        }
      } else {
        Button("Wskaż folder tej sesji…") { store.pick() }
        if store.folder != nil {
          Hint("Wybrany folder ma inny klucz. Aby wznowić zespół, wskaż jego oryginalny katalog.")
        }
      }
    }
    if !people.isEmpty {
      Card {
        HStack {
          Text("Zespół").font(.title3.bold())
          Spacer()
          Text("Tokeny  /  ostatnie 60 s").font(.caption).foregroundStyle(.secondary)
        }
        if store.snapshot.partial == true { Hint("Dane częściowe. Źródło mogło się zmienić.") }
        ForEach(tree, id: \.0.id) { a, depth in
          Button {
            store.snapshot.content = nil
            store.person = a.id
            store.revision += 1
          } label: {
            HStack(spacing: 9) {
              if depth > 0 {
                Image(systemName: "arrow.turn.down.right").foregroundStyle(.secondary).padding(
                  .leading, CGFloat(min(5, depth - 1) * 11))
              }
              VStack(alignment: .leading, spacing: 3) {
                Text(a.name).fontWeight(.semibold)
                Text("\(a.cli) · \(a.model)").lineLimit(1).foregroundStyle(.secondary)
                Text("\(a.state) · \(a.action)").font(.callout).foregroundStyle(
                  a.state == "wymaga zgody" ? Color.orange : .secondary)
              }
              Spacer(minLength: 2)
              VStack(alignment: .trailing) {
                Text(number(a.total?.total)).fontWeight(.medium)
                Text(a.delta.map { "+\(number($0))" } ?? "—").foregroundStyle(Color.ink)
                if a.repeats >= 4 { Text("Pętla? ×\(a.repeats)").foregroundStyle(.orange) }
              }.monospacedDigit()
              Image(systemName: "chevron.right").font(.caption)
            }.padding(9).background(
              a.id == store.person ? Color.ink.opacity(0.12) : .clear, in: .rect(cornerRadius: 8)
            ).contentShape(Rectangle())
          }.buttonStyle(.plain).accessibilityAddTraits(a.id == store.person ? .isSelected : [])
        }
      }
    } else {
      Hint("Brak dostępnych profili w tym zapisie.")
    }
    if let a = people.first(where: { $0.id == store.person }) {
      PersonPanel(store: store, person: a).id(a.id)
    }
  }
}
struct PersonPanel: View {
  var store: Store, person: Person
  @Local var search = ""
  var body: some View {
    let p = person
    Card {
      Text(p.name + " · " + p.role).font(.title3.bold())
      Text([p.cli, p.model, p.effort].compactMap { $0 }.joined(separator: " · ")).foregroundStyle(
        .secondary)
      if p.repeats >= 4 {
        Hint(
          "Możliwa pętla. To samo narzędzie wywołano \(p.repeats) razy z tymi samymi argumentami w ciągu minuty.",
          "exclamationmark.triangle")
      }
      if let c = store.snapshot.content {
        if !c.question.isEmpty || p.state == "wymaga zgody" {
          BodyText("Prośba o decyzję", c.question)
          if let r = store.current, let c = store.conversation(for: r) {
            Button("Przejdź do rozmowy") {
              store.conversation = c.id
              store.navigate(.chat)
            }
          }
          Hint("Odpowiedz w źródłowej rozmowie. Jeśli otwarto ją poza aplikacją, wróć do jej okna.")
        }
        BodyText("Zadanie", c.task)
        BodyText("Odpowiedź", c.answer)
        BodyText("Błąd", c.error)
        DisclosureGroup("Tokeny, narzędzia i czas") {
          VStack(alignment: .leading, spacing: 8) {
            ForEach(["Łącznie", "Tura"], id: \.self) { name in
              let u = name == "Tura" ? p.turn : p.total
              Text(
                "\(name)   \(number(u?.total))   ·   wejście \(number(u?.input))   ·   wyjście \(number(u?.output))   ·   z pamięci \(number(u?.cached))"
              )
            }
            Text("Narzędzia  \(number(p.tools))   ·   Kod wyjścia  \(number(p.exit))")
            Text("Praca  \(number(p.work)) ms   ·   Tura  \(number(p.duration)) ms")
            Text(
              "Ostatnia aktywność  \(dateText((p.last ?? 0).multipliedReportingOverflow(by:1000).partialValue))"
            )
            if !p.samples.isEmpty {
              Text("Łączne tokeny w próbkach co 5 s")
              let peak = max(1, p.samples.map(\.total).max() ?? 1)
              HStack(alignment: .bottom, spacing: 2) {
                ForEach(p.samples.suffix(60), id: \.bucket) { sample in
                  RoundedRectangle(cornerRadius: 2).fill(Color.ink).frame(
                    height: max(2, 55 * Double(sample.total) / Double(peak))
                  ).help(number(sample.total))
                }
              }.frame(height: 55)
            }
          }.font(.callout).frame(maxWidth: .infinity, alignment: .leading)
        }
        if !c.notes.isEmpty {
          Divider()
          Text("Operacje i zdarzenia").font(.headline)
          TextField("Szukaj pliku lub czynności", text: $search).textFieldStyle(.roundedBorder)
          ForEach(Array(c.notes.enumerated()), id: \.offset) { _, note in
            if search.isEmpty || note.text.localizedCaseInsensitiveContains(search) {
              BodyText(note.ms == 0 ? "Szczegóły" : dateText(note.ms), note.text)
            }
          }
        }
        ForEach(c.limits, id: \.self) { Hint($0) }
        Button("Pełne operacje w monitorze") { store.monitor(false) }
      } else {
        Hint("Odczytuję szczegóły…")
      }
    }
  }
}
