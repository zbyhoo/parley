import SwiftUI

struct Guide: View {
  var store: Store
  var body: some View {
    if store.area == .models {
      Page("Dostawcy i modele", "Dostępny program nie gwarantuje logowania ani dostępu do modelu.")
      {
        HStack {
          Button("Odczytaj katalogi") { store.perform { try await store.catalog() } }
          Button("Odśwież Antigravity…") {
            store.ask(
              "Odświeżyć modele Antigravity?",
              "Uruchomi odczyt listy modeli i może zaktualizować lokalny katalog Parley.", "Odśwież"
            ) {
              try await store.catalog(true)
            }
          }
        }
        ForEach(store.providers) { p in
          Card {
            HStack {
              Text(p.id.capitalized).font(.title2.bold())
              Tag(p.installed ? "Dostępny" : "Brak programu", p.installed ? .ink : .secondary)
              Spacer()
              Text(p.coordinator ? "Prowadzący lub agent" : "Agent").foregroundStyle(.secondary)
            }
            BodyText("Źródło", p.source)
            BodyText("Domyślny model", p.preferred)
            BodyText("Poziomy wysiłku", p.efforts.joined(separator: " · "))
            DisclosureGroup("Modele (\(p.models.count))") {
              ForEach(p.models, id: \.self) { m in
                HStack {
                  Text(m).textSelection(.enabled)
                  Spacer()
                  if p.installed && p.coordinator {
                    Button("Wybierz") {
                      store.host = p.id
                      store.model = m
                      store.navigate(.new)
                    }
                  }
                }
              }
            }
          }
        }
        if let dir = store.folder,
          store.providers.contains(where: { $0.id == "pi" && $0.installed })
        {
          Button("Przykładowe zadanie dla dwóch agentów Pi…") {
            store.ask(
              "Uruchomić przykład Pi?",
              "Dwa zadania trafią do lokalnego Pi w \(dir.path). Wymagany jest skonfigurowany model i LM Studio.",
              "Uruchom"
            ) {
              try await store.launch(.demo(""), "Przykład Pi", at: dir)
            }
          }
        }
      }
    } else {
      Page(
        "Jak korzystać z Parley?", "Prowadzący rozmawia z Tobą i może zlecać pracę innym agentom."
      ) {
        tip(
          "Pierwsze zadanie",
          "Wybierz zaufany folder i asystenta. Napisz pytanie i kliknij Zadaj pytanie. Potwierdź wysłanie. Odpowiedź możesz skopiować lub dopytać o szczegóły. Przed zamknięciem skopiuj ważne wyniki."
        )
        tip(
          "Codex nie rozpoznaje folderu",
          "W zwykłym folderze Codex może odmówić odpowiedzi. Kliknij Zmień prowadzącego lub Rozmowa interaktywna z Codexem. W formularzu zostanie bieżący szkic bez historii. Sprawdź treść przed wysłaniem. Zaufaj folderowi tylko wtedy, gdy znasz jego pochodzenie."
        )
        tip(
          "Rozmowa zaawansowana",
          "Wybierz ją, aby utworzyć zespół, udzielać zgód albo pracować w tle. Zapis zespołu pozwala zmieniać pliki. Po otwarciu rozmowy sprawdź, czy czeka na wiadomość. Wstaw tekst i zatwierdź Enterem. Przy pierwszym użyciu program może wymagać logowania lub potwierdzenia zaufania."
        )
        tip(
          "Decyzje i bezpieczeństwo",
          "Czytaj cały formularz. Zmieniaj wybór strzałkami lub klawiszem Tab. Spacją zaznacz pole. Enter potwierdza bieżący wybór. Wróć wysyła Escape. Jeśli nie widzisz wyboru, nie zatwierdzaj. W zewnętrznej rozmowie decyzje podejmuje się w jej własnym oknie."
        )
        tip(
          "Zespół i role",
          "W rozmowie podaj imiona, zadania, programy, modele i poziom wysiłku. Poproś o niezależną ocenę, limit równoległych prac, drzewo ról lub zapis szablonu. Uzgodnij najpierw, czy zespół może dzielić się odpowiedziami z innymi dostawcami."
        )
        tip(
          "Sesje i wznawianie",
          "W Historii wybierz sesję i wskaż ten sam folder. Jeśli jest zapis, pojawi się Wznów zespół. Wstrzymane zadania wymagają osobnego polecenia w rozmowie. W Pracy w tle połączysz się z odłączoną rozmową. Zatrzymanie nie cofa zmian."
        )
        tip(
          "Monitor i historia",
          "Wybierz sesję, a potem osobę. Dostępne są tylko zgłoszone dane. Kreska oznacza brak pomiaru. Pełne operacje działają w chronionym monitorze w trakcie sesji. Możliwa pętla oznacza co najmniej cztery identyczne wywołania w minutę. Sprawdź, czy wyniki się zmieniają."
        )
        tip(
          "Prywatność i koszty",
          "Rozmowy i pliki mogą być wysyłane do dostawców. Programy stosują własne ustawienia dostępu. Pamięć, historie dostawców, zapisy zespołów, harmonogram i kolejka są osobne. Zapis lokalny może być niezaszyfrowany. Nie podawaj sekretów. Praca w tle i kolejne tury mogą być płatne."
        )
        tip(
          "Usługa i gotowe zadania",
          "Wybierz Zarządzaj usługą. Instalacja ustawia start po zalogowaniu. Zatrzymaj usługę przed zmianą listy dozwolonych zadań. Uruchom ją ponownie, aby zlecić pracę w Kolejce."
        )
        tip(
          "Skróty",
          "⌘N  Nowe zadanie     ⌘O  Folder     ⌘R  Odśwież     ⌘1  Rozmowy     ⌘2  Aktywne sesje     ⌘3  Historia     ⌘,  Ustawienia"
        )
      }
    }
  }
  func tip(_ title: String, _ body: String) -> some View {
    Card {
      Text(title).font(.headline)
      Text(body).lineSpacing(3).fixedSize(horizontal: false, vertical: true)
    }
  }
}
