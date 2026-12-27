import SwiftUI

struct Root: View {
  @Bindable var store: Store
  var testing = false
  var body: some View {
    HStack(spacing: 0) {
      sidebar
      Divider()
      VStack(spacing: 0) {
        HStack(spacing: 10) {
          Label(store.area.rawValue, systemImage: store.area.icon).font(.headline)
          Spacer()
          if store.busy || store.checking { ProgressView().controlSize(.small) }
          if let folder = store.folder {
            Button {
              store.pick()
            } label: {
              Label(folder.lastPathComponent, systemImage: "folder").lineLimit(1)
            }.help(folder.path)
          }
          Button {
            store.revision += 1
          } label: {
            Image(systemName: "arrow.clockwise")
          }.help("Odśwież (⌘R)").accessibilityLabel("Odśwież").keyboardShortcut("r")
        }.padding(.horizontal, 20).frame(height: 52)
        Divider()
        if !store.error.isEmpty || !store.message.isEmpty {
          HStack {
            Label(
              store.error.isEmpty ? store.message : store.error,
              systemImage: store.error.isEmpty ? "checkmark.circle" : "exclamationmark.triangle")
            Spacer()
            Button("Zamknij") {
              store.message = ""
              store.error = ""
            }
          }.padding(12).background(
            store.error.isEmpty ? Color.ink.opacity(0.1) : Color.orange.opacity(0.15))
        }
        workspace.frame(maxWidth: .infinity, maxHeight: .infinity).id(store.area)
      }.background(Color.canvas)
    }
    .tint(Color.ink).environment(\.locale, Locale(identifier: "pl_PL"))
    .frame(minWidth: 1000, minHeight: 660)
    .alert(
      store.decision?.title ?? "",
      isPresented: Binding(
        get: { store.decision != nil }, set: { if !$0 { store.decision = nil } }),
      presenting: store.decision
    ) { d in
      Button("Anuluj", role: .cancel) {}.keyboardShortcut(.defaultAction)
      Button(d.confirm, role: d.destructive ? .destructive : nil) { store.perform(d.action) }
    } message: {
      Text($0.detail)
    }
    .task { if !testing { await store.bootstrap() } }
    .task(id: store.refreshID) { if !testing { await store.observe() } }
  }
  @ViewBuilder var workspace: some View {
    if store.version != "parley 0.17.0" && ![Area.start, .settings, .help].contains(store.area) {
      if store.checking {
        ProgressView("Sprawdzam Parley…")
      } else {
        Blank("Sprawdź wersję programu", Failure.cli.rawValue, "exclamationmark.triangle")
      }
    } else if store.area.project && store.folder == nil && store.area != .new {
      Page(store.area.rawValue, "Te dane dotyczą jednego projektu.") {
        Card { Folder(store: store) }
      }
    } else {
      switch store.area {
      case .start: Welcome(store: store)
      case .new: Compose(store: store)
      case .service: ServicePanel(store: store, testing: testing)
      case .chat: Chats(store: store)
      case .live, .history, .queue: Monitor(store: store, testing: testing)
      case .models, .help: Guide(store: store)
      default: Tools(store: store, testing: testing).id(store.folder?.path)
      }
    }
  }
  var sidebar: some View {
    VStack(alignment: .leading, spacing: 0) {
      HStack(spacing: 9) {
        Mark().frame(width: 39, height: 39)
        Text("Parley").font(.system(size: 23, weight: .bold, design: .rounded))
      }
      .padding(.leading, 4).padding(.vertical, 17)
      Button {
        store.navigate(.new)
      } label: {
        Label("Nowe zadanie", systemImage: "plus").frame(maxWidth: .infinity)
      }.buttonStyle(Primary()).keyboardShortcut("n")
      ScrollView {
        VStack(alignment: .leading, spacing: 2) {
          group("Praca", [.start, .chat, .live, .history, .background])
          group("Automatyzacja", [.queue, .schedule, .service])
          group("Projekt", [.memory, .stats, .logs])
          group("Aplikacja", [.models, .settings, .help])
        }
      }.scrollIndicators(.automatic)
      Divider()
      Button {
        store.navigate(.service)
      } label: {
        HStack(spacing: 8) {
          Circle().fill(store.online ? Color.ink : .secondary).frame(width: 8, height: 8)
          Text(
            store.checking
              ? "Sprawdzam usługę…" : store.online ? "Usługa działa" : "Usługa niedostępna"
          ).font(.callout)
          Spacer()
          Image(systemName: "chevron.right").font(.caption)
        }.padding(.vertical, 15)
      }.buttonStyle(.plain)
    }.padding(.horizontal, 15).frame(width: 215).background(.regularMaterial)
  }
  func group(_ name: String, _ items: [Area]) -> some View {
    VStack(alignment: .leading, spacing: 2) {
      Text(name.uppercased()).font(.caption.weight(.semibold)).tracking(1).foregroundStyle(
        .secondary
      ).padding(.top, 16).padding(.leading, 10).padding(.bottom, 4)
      ForEach(items) { item in
        let selected = item == store.area
        Button {
          store.navigate(item)
        } label: {
          HStack(spacing: 9) {
            Image(systemName: item.icon).frame(width: 18)
            Text(item.rawValue).fontWeight(selected ? .semibold : .regular)
            Spacer(minLength: 0)
            if item == .chat && !store.conversations.isEmpty {
              Text("\(store.conversations.count)").monospacedDigit()
            }
            if item == .queue && store.queued > 0 { Text("\(store.queued)").monospacedDigit() }
          }.padding(.horizontal, 10).frame(height: 31).contentShape(Rectangle())
            .background(selected ? Color.ink.opacity(0.13) : .clear, in: .rect(cornerRadius: 8))
            .foregroundStyle(selected ? Color.ink : .primary)
        }.buttonStyle(.plain).accessibilityAddTraits(selected ? .isSelected : [])
      }
    }
  }
}
struct Welcome: View {
  var store: Store
  var body: some View {
    Page("Witaj w Parley", "Zleć pracę jednemu asystentowi lub zbierz zespół do wspólnego zadania.")
    {
      if !store.startLoaded && store.error.isEmpty && store.conversations.isEmpty {
        ProgressView("Szukam ostatnich sesji…")
      } else if store.snapshot.rows.isEmpty && store.conversations.isEmpty {
        VStack(alignment: .leading, spacing: 15) {
          HStack {
            Label("Pierwsze kroki", systemImage: "sparkles").font(.title2.bold())
            Spacer()
            Tag("3 kroki")
          }
          HStack(alignment: .top, spacing: 22) {
            step("01", "Wybierz folder", "Wskaż materiały, z którymi zespół będzie pracować.")
            step("02", "Opisz cel", "Wybierz prowadzącego i napisz, czego potrzebujesz.")
            step("03", "Sprawdź i wyślij", "Potwierdź wysłanie. Wynik znajdziesz w Rozmowach.")
          }
          Button("Zacznij zadanie") { store.navigate(.new) }.buttonStyle(Primary())
        }.padding(23).background(
          LinearGradient(
            colors: [Color.ink.opacity(0.12), Color.ink.opacity(0.03)], startPoint: .topLeading,
            endPoint: .bottomTrailing), in: .rect(cornerRadius: 18))
        Card { Folder(store: store) }
      } else {
        if !store.conversations.isEmpty {
          Card {
            Text("Twoje rozmowy").font(.title3.bold())
            ForEach(store.conversations.suffix(3).reversed()) { chat in
              Button {
                store.conversation = chat.id
                store.navigate(.chat)
              } label: {
                HStack {
                  Image(systemName: "text.bubble")
                  Text(chat.title)
                  if chat.simple != nil { Text("Pytanie tymczasowe").font(.caption) }
                  Text(chat.simple?.turns.first?.prompt ?? chat.folder.lastPathComponent).lineLimit(
                    1
                  ).foregroundStyle(.secondary)
                  Spacer()
                  Tag(chat.status)
                  Image(systemName: "chevron.right")
                }.contentShape(Rectangle())
              }.buttonStyle(.plain)
            }
          }
        }
        sessions("Teraz", store.snapshot.rows.filter(\.live), .live)
        sessions(
          "Ostatnie sesje",
          store.snapshot.rows.filter { !$0.live }.sorted { $0.updated > $1.updated }, .history)
      }
      if store.snapshot.incomplete {
        Hint("Część sesji jest niedostępna. Sprawdź dostęp do zapisów.")
      }
      HStack(spacing: 15) {
        summary("Aktywne sesje", store.snapshot.rows.filter(\.live).count, .live)
        summary("W kolejce", store.online ? store.queued : nil, .queue)
        summary("Dostępni prowadzący", store.available.count, .models)
      }
      if store.available.isEmpty && !store.checking {
        Hint(
          "Potrzebujesz skonfigurowanego Codexa, Claude lub Pi. Sprawdź dostępność w sekcji Dostawcy i modele.",
          "exclamationmark.triangle")
      }
      Hint(
        "Usługa jest opcjonalna. Rozmowy i historia działają również bez niej. W Pomocy znajdziesz opis prywatności, kosztów i zgód.",
        "shield")
    }
  }
  @ViewBuilder func sessions(_ label: String, _ rows: [Session], _ area: Area) -> some View {
    if !rows.isEmpty {
      Card {
        HStack {
          Text(label).font(.title3.bold())
          Spacer()
          Button("Zobacz wszystkie") { store.navigate(area) }.buttonStyle(.link)
        }
        ForEach(rows.prefix(4)) { row in
          Button {
            store.show(row)
          } label: {
            HStack(spacing: 12) {
              Image(systemName: row.queue ? "tray" : area.icon).foregroundStyle(Color.ink)
              VStack(alignment: .leading, spacing: 4) {
                Text(row.title).font(.headline).lineLimit(1)
                Text("\(row.host) · \(row.session)").font(.caption).foregroundStyle(.secondary)
                  .lineLimit(1)
              }
              Spacer()
              Text(dateText(row.updated)).font(.callout).foregroundStyle(.secondary)
              Tag(polish(row.status))
              Image(systemName: "chevron.right")
            }.contentShape(Rectangle())
          }.buttonStyle(.plain)
        }
      }
    }
  }
  func step(_ n: String, _ title: String, _ description: String) -> some View {
    VStack(alignment: .leading, spacing: 7) {
      Text(n).font(.title.bold()).foregroundStyle(Color.ink)
      Text(title).font(.headline)
      Text(description).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
    }.frame(maxWidth: .infinity, alignment: .leading)
  }
  func summary(_ name: String, _ count: Int?, _ area: Area) -> some View {
    Button {
      store.navigate(area)
    } label: {
      Card {
        HStack {
          Text(number(count)).font(.title.bold())
          Spacer()
          Image(systemName: area.icon).font(.title2).foregroundStyle(Color.ink)
        }
        Text(name).foregroundStyle(.secondary)
      }
    }.buttonStyle(.plain)
  }
}
struct Compose: View {
  @Bindable var store: Store
  @Local var team = false
  var body: some View {
    Page(
      store.simple ? "O co chcesz zapytać?" : "Co chcesz zrobić?",
      store.simple
        ? "Wybierz folder i napisz pytanie. Odpowiedź przeczytasz w Rozmowach."
        : "Otworzysz rozmowę z prowadzącym. Wiadomość pozostanie szkicem do Twojego potwierdzenia."
    ) {
      Picker("Tryb pracy", selection: $store.simple) {
        Text("Zadaj pytanie").tag(true)
        Text("Rozmowa zaawansowana i zespół").tag(false)
      }.pickerStyle(.segmented).onChange(of: store.simple) {
        store.access = .standard
        store.teamWrite = false
      }
      Card { Folder(store: store) }
      Card {
        HStack {
          Picker("Prowadzący", selection: $store.host) {
            if store.host.isEmpty { Text("Brak dostępnych").tag("") }
            ForEach(store.available) { Text($0.id.capitalized).tag($0.id) }
          }
          Models(store: store, host: store.host, value: $store.model)
        }
        Editor(
          text: $store.draft,
          prompt: store.simple
            ? "Na przykład: Jakie terminy pojawiają się w dokumentach?"
            : "Opisz oczekiwany wynik i to, czego zespół powinien unikać.",
          height: 120)
        HStack {
          if store.simple {
            Button("Wstaw przykład") {
              store.draft =
                "Podsumuj materiały z folderu prostym językiem. Wskaż trzy najważniejsze wnioski."
            }
          } else {
            Button("Zaplanuj zespół…") { team = true }.sheet(isPresented: $team) {
              TeamEditor(store: store, draft: $store.draft)
            }
            Menu("Przykłady") {
              Button("Przegląd materiałów") {
                store.draft =
                  "Przejrzyj dokumenty w tym folderze. Wypisz najważniejsze wnioski i wskaż braki. Nie zmieniaj plików."
              }
              Button("Zespół dwóch osób") {
                store.draft =
                  "Przygotuj w Parley dwie role tylko do odczytu. Ada sprawdzi spójność informacji, Jan oceni prostotę języka. Najpierw przedstaw skład i zaczekaj."
              }
              Button("Niezależne opinie") {
                store.draft =
                  "Utwórz panel do niezależnego porównania propozycji z folderu. Przed wysłaniem zadań zapytaj mnie o wybór dostawców i zgodę na wymianę odpowiedzi."
              }
            }.fixedSize()
          }
          Spacer()
          Text("\(store.draft.count) znaków").foregroundStyle(.secondary)
        }
      }
      if store.simple {
        if !store.draft.isEmpty && !Question.valid(store.draft) { Hint(Question.inputHint) }
        HStack {
          Hint(
            store.folder == nil
              ? "Najpierw wybierz zaufany folder."
              : "Tylko odczyt. Dostawca może otrzymać dane i naliczyć opłaty. Nie wklejaj haseł.",
            "lock.shield")
          Spacer()
          Button("Zadaj pytanie") { store.askQuestion() }.buttonStyle(Primary()).keyboardShortcut(
            .return, modifiers: .command
          )
          .disabled(
            store.folder == nil || store.host.isEmpty || store.busy || !Question.valid(store.draft)
              || (!store.model.isEmpty && !Validation.model(store.model)))
        }
      } else {
        Card {
          AccessForm(store: store)
          Divider()
          Toggle("Pomiń pamięć projektu i kontakt z innymi zespołami", isOn: $store.privacy)
          Hint(
            store.privacy
              ? "Parley nadal może zapisać zespół, a dostawca historię rozmowy."
              : "Fragmenty historii mogą trafić do innych dostawców. Możliwe pobranie ok. 531 MB.")
          Divider()
          Toggle("Kontynuuj w tle po zamknięciu aplikacji", isOn: $store.background)
          if store.background {
            Hint(
              "Wymaga GNU Screen. Odłącz rozmowę, aby później do niej wrócić. Wyłączenie Maca może przerwać pracę."
            )
          }
        }
        if !store.draft.isEmpty && !Validation.message(store.draft) {
          Hint(
            "Użyj zwykłego tekstu bez poleceń, tabulatorów i wierszy zaczynających się od !, / lub >."
          )
        }
      }
      if !store.model.isEmpty && !Validation.model(store.model) {
        Hint("Wybierz model z listy albo usuń jego nazwę, aby użyć domyślnego.")
      }
      if store.available.isEmpty { Button("Sprawdź dostępne programy") { store.navigate(.models) } }
    }.safeAreaInset(edge: .bottom, spacing: 0) {
      if !store.simple {
        VStack(spacing: 0) {
          Divider()
          HStack {
            Hint(
              store.folder == nil
                ? "Najpierw wybierz folder projektu."
                : store.host.isEmpty
                  ? "Wybierz dostępnego prowadzącego."
                  : store.access == .codexEdit && !store.teamWrite
                    ? "Zaznacz zgodę na zapis zespołu lub wybierz tylko odczyt."
                    : "Modele mogą być płatne. Prowadzący używa własnych uprawnień. Przed startem sprawdź zakres zapisu.",
              "lock.shield")
            Spacer()
            Button("Otwórz rozmowę") { store.openTask() }.buttonStyle(Primary()).disabled(
              store.busy || store.folder == nil || store.host.isEmpty
                || (!store.model.isEmpty && !Validation.model(store.model))
                || (try? store.access.arguments(store.host, team: store.teamWrite)) == nil
                || (!store.draft.isEmpty && !Validation.message(store.draft))
            ).keyboardShortcut(.return, modifiers: .command)
          }.frame(maxWidth: 860).padding(.horizontal, 30).padding(.vertical, 12)
        }.background(.regularMaterial)
      }
    }
  }
}
struct Models: View {
  var store: Store, host: String
  @Binding var value: String
  var required = false
  var body: some View {
    HStack {
      TextField(required ? "Wybierz model" : "Model domyślny", text: $value).accessibilityLabel(
        "Identyfikator modelu")
      Menu("Modele") {
        if !required { Button("Domyślny") { value = "" } }
        ForEach(store.providers.first { $0.id == host }?.models ?? [], id: \.self) { m in
          Button(m) { value = m }
        }
      }.fixedSize()
    }
  }
}
