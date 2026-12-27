import SwiftUI

struct Chats: View {
  @Bindable var store: Store
  var body: some View {
    if store.conversations.isEmpty {
      VStack {
        Blank(
          "Tu pojawią się Twoje rozmowy",
          "Rozpocznij zadanie, wznów zespół z Historii lub otwórz sesję z sekcji Praca w tle.",
          "bubble.left.and.bubble.right")
        Button("Nowe zadanie") { store.navigate(.new) }.buttonStyle(Primary())
      }.fixedSize(horizontal: false, vertical: true)
    } else {
      VStack(spacing: 12) {
        HStack {
          Picker("Rozmowa", selection: $store.conversation) {
            ForEach(store.conversations) { c in
              Text("\(c.title) · \(c.folder.lastPathComponent) · \(c.id.uuidString.prefix(4))").tag(
                Optional(c.id))
            }
          }.frame(maxWidth: 380)
          Spacer()
          if let chat = store.chat {
            Tag(chat.status, chat.running ? .ink : .secondary)
            if chat.running {
              if let id = chat.attached {
                Button("Odłącz do tła") {
                  store.perform {
                    _ = try await store.client.text(.control(.detach, id), chat.folder)
                  }
                }
              }
              Button(chat.monitoring ? "Zamknij podgląd" : "Zatrzymaj", role: .destructive) {
                if chat.monitoring {
                  Task { await chat.channel.stop() }
                } else {
                  store.ask(
                    "Zatrzymać pracę?",
                    "Przerwie rozmowę w folderze \(chat.folder.path). Wcześniejsze działania pozostaną.",
                    "Zatrzymaj"
                  ) {
                    if let id = chat.attached {
                      _ = try await store.client.text(.control(.stop, id), chat.folder)
                    } else {
                      if let work = chat.work { work.cancel() } else { await chat.channel.stop() }
                    }
                  }
                }
              }
            } else {
              Button("Zamknij") {
                store.close(chat)
              }
            }
          }
        }
        if let chat = store.chat {
          if let dialogue = chat.simple {
            QuestionPanel(store: store, chat: chat, dialogue: dialogue).id(chat.id)
          } else {
            ScreenPanel(store: store, chat: chat).id(chat.id)
          }
        }
      }.padding(17)
    }
  }
}
struct ScreenPanel: View {
  var store: Store
  @Bindable var chat: Conversation
  @Local var follow = true
  @Local var team = false
  var body: some View {
    VStack(spacing: 10) {
      HStack {
        Text(chat.folder.path).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
          .textSelection(.enabled)
        Spacer()
        Toggle("Śledź koniec", isOn: $follow)
      }
      if let session = store.chatSession {
        HStack {
          Tag(polish(session.status))
          if session.status == "needs_decision" {
            Text("Sprawdź pytanie i wybór przed zatwierdzeniem.").fontWeight(.semibold)
          }
          Spacer()
          Button("Zobacz zespół") {
            store.navigate(.live)
            store.selection = session.id
          }
        }
      }
      ScrollViewReader { proxy in
        ScrollView([.vertical, .horizontal]) {
          VStack(alignment: .leading, spacing: 0) {
            Text(
              verbatim: chat.screen.isEmpty
                ? (chat.running ? "Otwieram…" : "Brak odpowiedzi. Sprawdź program i folder.")
                : chat.screen
            )
            .font(.system(size: 12.5, design: .monospaced)).textSelection(.enabled).fixedSize()
            Color.clear.frame(height: 1).id("end")
          }.padding(12)
        }.frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
          .background(Color.panel, in: .rect(cornerRadius: 12))
          .onChange(of: chat.screen) { if follow { proxy.scrollTo("end", anchor: .bottomLeading) } }
      }
      if chat.running && !chat.interactive {
        Hint(
          "Praca trwa. Wynik przykładu pojawi się tutaj. Wyniki zadań cyklicznych znajdziesz w Harmonogramie."
        )
      } else if chat.running {
        HStack(spacing: 5) {
          ForEach(InputKey.allCases, id: \.self) { key in
            Button(key.rawValue) { store.key(key, for: chat) }
              .accessibilityLabel(
                ["↑": "W górę", "↓": "W dół", "←": "W lewo", "→": "W prawo"][key.rawValue]
                  ?? key.rawValue)
          }
        }.controlSize(.small)
        if chat.monitoring {
          HStack {
            if chat.local {
              monitorKey("Zespół", .tree)
              monitorKey("Sesje", .teams)
              monitorKey("Operacje", .ops)
              monitorKey("Statystyki", .stats)
              monitorKey("Historia", .memory)
              monitorKey("Modele", .mode)
              monitorKey("Wykres", .scale)
            } else {
              monitorKey("Aktywne / historia", .history)
              monitorKey("Strona w górę", .pageUp)
              monitorKey("Strona w dół", .pageDown)
            }
          }
          Hint(
            "Wybierz sesję strzałkami i naciśnij Enter. Wybierz agenta i ponownie naciśnij Enter. Wróć zamyka szczegóły."
          )
        } else {
          Hint(
            "To ekran prowadzącego. Przy pytaniach użyj strzałek, Spacji i Enter. Sprawdź wybór przed zatwierdzeniem. Nie podawaj haseł.",
            "hand.raised")
          Editor(text: $chat.draft, prompt: "Wiadomość do prowadzącego", height: 75)
          HStack {
            Button("Zespół…") { team = true }.sheet(isPresented: $team) {
              TeamEditor(store: store, draft: $chat.draft)
            }
            Menu("Podpowiedzi") {
              ForEach(
                [
                  "Pokaż skład zespołu, role i bieżące zadania.",
                  "Sprawdź, kto czeka na moją decyzję, i pokaż mi pytanie.",
                  "Pokaż dostępne szablony zespołu.",
                  "Pokaż aktywność innych zespołów i moją skrzynkę.",
                  "Podsumuj wyniki, zużycie tokenów i możliwe pętle.",
                  "Zatrzymaj wszystkich podagentów i wyczyść kolejki.",
                ], id: \.self
              ) { s in Button(s) { chat.draft = s } }
            }.fixedSize()
            Spacer()
            Button("1. Wstaw wiadomość") {
              let text = chat.draft
              let expected = chat.screen
              store.ask(
                "Wstawić tekst do rozmowy?",
                "Upewnij się, że prowadzący oczekuje wiadomości. W formularzu znaki mogą wybrać opcję. Bez trybu wklejania wiersze połączą się spacjami.",
                "Wstaw"
              ) {
                try await chat.channel.insert(text, expected: expected)
                if text == chat.draft { chat.draft = "" }
              }
            }.disabled(chat.screen.isEmpty || !Validation.message(chat.draft))
            Button("2. Wyślij (Enter)") { store.key(.enter, for: chat) }.buttonStyle(
              .borderedProminent
            ).disabled(!chat.draft.isEmpty || chat.screen.isEmpty)
          }
          if !chat.draft.isEmpty && !Validation.message(chat.draft) {
            Hint(
              "Użyj zwykłego tekstu bez tabulatorów i poleceń. Wiersz nie może zaczynać się od !, / ani >."
            )
          }
        }
      } else {
        Hint("Połączenie zamknięte. Sprawdź ostatni komunikat i historię sesji.")
      }
    }
  }
  func monitorKey(_ title: String, _ k: MonitorKey) -> some View {
    Button(title) { store.perform { try await chat.channel.monitor(k) } }
  }
}
