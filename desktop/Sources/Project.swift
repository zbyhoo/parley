import SwiftUI

struct Schedule: View {
  var store: Store, dir: URL, rows: [Record]
  @Local var host = "codex"
  @Local var model = ""
  @Local var period = "1"
  @Local var unit = "d"
  @Local var draft = ""
  @Local var result = ""
  @Local var resultID = ""
  var body: some View {
    Card {
      Text("Zadanie cykliczne").font(.title3.bold())
      HStack {
        TextField("Co ile", text: $period).frame(width: 65)
        Picker("Powtarzaj", selection: $unit) {
          Text("minut").tag("m")
          Text("godzin").tag("h")
          Text("dni").tag("d")
        }
        Picker("Program", selection: $host) {
          ForEach(["codex", "claude", "pi", "agy"], id: \.self) { Text($0).tag($0) }
        }.onChange(of: host) { model = "" }
        Models(store: store, host: host, value: $model, required: true)
      }
      Editor(text: $draft, prompt: "Co sprawdzać w tym folderze?", height: 75)
      Button("Dodaj do harmonogramu") {
        store.mutate(
          .add(period + unit, host, model, draft), "Dodać zadanie co \(period) \(unit)?",
          "Zadanie i ostatni wynik będą przechowywane lokalnie. Treść trafi do programu \(host) i może być widoczna w argumentach procesu. Jeśli harmonogram działa, zadanie ruszy po upływie interwału. Kolejne wykonania mogą być płatne.",
          "Dodaj")
      }.disabled((try? Command.add(period + unit, host, model, draft).arguments()) == nil)
      Hint(
        "Wymagany jest identyfikator modelu. Po dodaniu pierwszego zadania włącz harmonogram. Programy pracują kolejno w trybie odczytu."
      )
    }
    HStack {
      Button("Włącz w tle") {
        store.mutate(
          .schedule(.start), "Włączyć harmonogram?",
          "Wszystkie wpisy mogą wielokrotnie wysyłać dane do dostawców i naliczać opłaty. Wymaga GNU Screen.",
          "Włącz")
      }
      Button("Uruchom w oknie") {
        store.ask(
          "Uruchomić harmonogram?",
          "Zadania w \(dir.path) mogą wielokrotnie naliczać opłaty. Proces będzie widoczny w Rozmowach.",
          "Uruchom"
        ) {
          try await store.launch(.schedule(.run), "Harmonogram", at: dir)
        }
      }
      Button("Zatrzymaj tło") {
        store.mutate(
          .schedule(.stop), "Zatrzymać harmonogram w tle?", "Bieżąca próba może zostać przerwana.",
          "Zatrzymaj")
      }
      Button("Stan w tle") { store.navigate(.background) }
    }
    ForEach(rows.indices, id: \.self) { i in
      let row = rows[i]
      let task = row.sub("task")
      let id = row.s("id")
      Card {
        HStack {
          Text("\(task.s("backend")) · \(task.s("model"))").font(.headline)
          Spacer()
          Tag(polish(row.s("status")))
        }
        Text(task.s("task")).textSelection(.enabled)
        Text(
          "Co \(row.n("every_ms")/60000) min   ·   Następny termin  \(dateText(row.n("next_ms")))"
        ).foregroundStyle(.secondary)
        HStack {
          Button("Ostatni wynik") {
            store.perform {
              let value = try await store.client.run(.result(id), dir).first
              resultID = id
              result =
                [value?.s("result"), value?.s("error")].compactMap { $0 }.first { !$0.isEmpty }
                ?? "Nie ma jeszcze wyniku."
            }
          }
          Button("Usuń", role: .destructive) {
            store.mutate(
              .remove(id), "Usunąć wpis \(id)?",
              "Zniknie też ostatni wynik. Rozpoczęta tura będzie trwała nadal.", "Usuń")
          }
        }
        if resultID == id { BodyText("Ostatni wynik", result) }
      }
    }
  }
}
struct MemoryTools: View {
  @Local var sharing = Sharing.local
  var store: Store, info: Record, dir: URL
  @Local var query = ""
  @Local var team = ""
  @Local var turnID = ""
  @Local var rows = [Record]()
  @Local var semantic = false
  var body: some View {
    Card {
      HStack {
        Text("Pamięć projektu").font(.title3.bold())
        Spacer()
        Tag(info.b("enabled") ? "Włączona" : "Wyłączona")
      }
      if info.b("enabled") {
        Text(
          info.b("share")
            ? "Podpowiedzi również dla zewnętrznych dostawców"
            : info.b("local") ? "Podpowiedzi dla lokalnego Pi" : "Tylko dla Ciebie")
        Text(
          "Tury  \(info.sub("counts").n("turns"))   ·   Fragmenty  \(info.sub("counts").n("chunks"))   ·   Wektory  \(info.sub("counts").n("vectors"))"
        )
        if info.b("semantic") { Text("Wyszukiwanie semantyczne  \(info.s("model_status"))") }
        Divider()
        HStack {
          TextField("Szukaj w pytaniach i odpowiedziach", text: $query).onSubmit {
            fetch(.search, query)
          }
          Button("Szukaj") { fetch(.search, query) }.disabled(query.isEmpty)
          Button("Ostatnie") { fetch(.recent, "") }
        }
        HStack {
          TextField("Numer tury", text: $turnID)
          Button("Otwórz") { fetch(.read, turnID) }
          Button("Pokaż sąsiednie") { fetch(.context, turnID) }
        }
      }
      DisclosureGroup("Zarządzaj pamięcią") {
        VStack(alignment: .leading, spacing: 12) {
          Toggle("Używaj wyszukiwania semantycznego po włączeniu", isOn: $semantic)
          Picker("Dostęp do wyników", selection: $sharing) {
            ForEach(Sharing.allCases, id: \.self) { Text($0.rawValue).tag($0) }
          }
          Hint(sharing.warning)
          Button("Włącz pamięć z tymi ustawieniami…") {
            store.mutate(
              .enableMemory(sharing, semantic), "Włączyć pamięć? " + sharing.rawValue,
              "\(sharing.warning) Zastąpi ustawienia i usunie powiązania. \(semantic ? "Możliwe pobranie ok. 531 MB.":"Wyszukiwanie tekstowe.")",
              "Włącz")
          }
          if info.b("enabled") {
            HStack {
              Button("Wyłącz") {
                store.mutate(
                  .memory(.disable), "Wyłączyć pamięć?", "Zachowane tury pozostaną na dysku.",
                  "Wyłącz")
              }
              Button("Uzupełnij indeks") {
                store.mutate(
                  .memory(.index), "Uzupełnić indeks?", "Może pobrać ok. 531 MB danych modelu.",
                  "Indeksuj")
              }
              Button("Powiąż folder…") {
                store.pick { url in
                  store.mutate(
                    .memory(.link, url.path), "Powiązać projekty?",
                    "Historia z \(url.path) może trafiać do podpowiedzi przy udostępnianiu po obu stronach.",
                    "Powiąż")
                }
              }
            }
            ForEach(info.sub("sources").fields.keys.sorted(), id: \.self) { key in
              Button("Odłącz \(info.sub("sources").s(key))") {
                store.mutate(
                  .memory(.unlink, key), "Odłączyć projekt?",
                  "Zakończy wyszukiwanie w powiązanym projekcie.", "Odłącz")
              }
            }
          }
          HStack {
            TextField("ID zespołu", text: $team)
            Button("Usuń tury zespołu", role: .destructive) {
              store.mutate(
                .memory(.forget, team), "Usunąć pamięć zespołu \(team)?",
                "Usunięcia nie można cofnąć.", "Usuń")
            }.disabled(!Validation.id(team))
            Button("Wyczyść całą pamięć", role: .destructive) {
              store.mutate(
                .memory(.clear), "Usunąć pamięć projektu?",
                "Wszystkie tury i indeksy tego projektu zostaną nieodwracalnie usunięte. Historie dostawców pozostaną.",
                "Wyczyść")
            }
          }
        }.padding(.top, 10)
      }
    }.onChange(of: store.revision) { rows = [] }
    ForEach(rows.indices, id: \.self) { i in
      let r = rows[i]
      Card {
        Text("Tura \(r.s("id")) · \(r.s("agent")) · \(r.s("team"))").font(.headline).textSelection(
          .enabled)
        BodyText("Pytanie", r.s("question"))
        BodyText("Odpowiedź", r.s("answer"))
        HStack {
          Button("Cała tura") { fetch(.read, r.s("id")) }
          Button("Kontekst") { fetch(.context, r.s("id")) }
        }
      }
    }
  }
  func fetch(_ op: Memory, _ arg: String) {
    store.perform {
      rows = try await store.client.run(.memory(op, arg), dir)
      if rows.isEmpty { store.message = "Brak pasujących tur." }
    }
  }
}
