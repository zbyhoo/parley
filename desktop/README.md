# Parley na Macu

Otwórz **Parley.app** w folderze [target](../target/) w Finderze. Aplikacja działa obok usługi użytkownika. Rozmowy działają bez kolejki. Instalacja usługi i włączenie jej po zalogowaniu wymagają Twojej decyzji. Wymaga Maca z Apple Silicon, macOS 14 lub nowszego, Parley 0.17.0 w standardowej lokalizacji Homebrew i skonfigurowanego programu prowadzącego. Lokalny podpis ad hoc nie obejmuje notaryzacji Apple.

## Pierwsze zadanie

1. Naciśnij **Nowe zadanie** i wskaż zaufany folder. Rozmowa ma dostęp do jego zawartości w zakresie dozwolonym przez program prowadzący.
2. Wybierz Codex, Claude lub Pi. Możesz zostawić domyślny model, wybrać go z listy albo wpisać identyfikator. Katalog lokalny nie gwarantuje dostępu na koncie. Antigravity i dodatkowe adaptery są dostępne dla podagentów.
3. Napisz, jaki wynik chcesz otrzymać. Przykładowo „Porównaj oba opisy. Wypisz rozbieżności, bez edycji plików”. Kliknij **Zadaj pytanie** lub ⌘↩. Sprawdź program i folder, następnie potwierdź przyciskiem **Wyślij**.
4. W **Rozmowach** poczekaj na gotową odpowiedź. Użyj **Kopiuj odpowiedź**, aby zachować wynik. Schowek może być dostępny dla innych aplikacji i urządzeń. **Zatrzymaj** przerywa bieżącą próbę. Szkic wróci do pola pytania. Przerwanie nie cofnie już wykonanych działań ani opłat.
5. Zadaj kolejne pytanie. Domyślnie ponownie wysyłasz dotychczasowe pytania z odpowiedziami z tego okna. Możesz to wyłączyć. Jeśli Pi zwróci pełny identyfikator sesji, możesz kontynuować bezpośrednio w Pi. Przed zamknięciem skopiuj ważne odpowiedzi. Aplikacja nie zapisuje tych rozmów na dysku.

**Start** pokazuje otwarte rozmowy, aktywne sesje i ostatnie zapisy. Wybierz pozycję, aby wrócić do pracy. Podpowiedzi dla nowych użytkowników pojawiają się przy pustej liście.

### Gdy Codex nie rozpoznaje folderu

Codex może odmówić wykonania prostego pytania w folderze poza projektem Git. Kliknij **Zmień prowadzącego** i wybierz dostępny program albo **Rozmowa interaktywna z Codexem**. Obie drogi otwierają formularz z folderem i aktualnym szkicem. Parley nie przenosi poprzednich odpowiedzi, nie wysyła pytania samoczynnie i nie nadaje zaufania. Jeśli masz inny niedokończony szkic, wróci po wyjściu z tego formularza.

W rozmowie interaktywnej Codex może sam zapytać o zaufanie. Sprawdź folder i jego pochodzenie. Gdy pojawi się prośba o dostęp, decyzja należy do Ciebie. Aplikacja nie zakłada repozytorium w wybranym folderze. [Podgląd komunikatu](../target/render/zaufanie.png).

## Rozmowa zaawansowana i zespół

1. Przełącz tryb w **Nowym zadaniu**. W opcji **Zaplanuj zespół** możesz dopisać rolę, wymagany model, opiekuna albo prośbę o rundę opinii. To szkic dla prowadzącego. Wykonanie sprawdź w sesji.
2. Sprawdź uprawnienia. Codex może tylko czytać lub zmieniać pliki w projekcie. Drugi tryb wymaga także włączenia zapisu zespołu. Claude ma tryb planowania i standardowe pytania o zgodę. Ustawienia własne prowadzącego mogą zezwalać na zmiany bez kolejnego pytania. Zapis zespołu to osobna zgoda dla bieżącej sesji. Możesz ją też zaznaczyć przy wznowieniu.
3. Kliknij **Otwórz rozmowę** i przeczytaj komunikat. Pierwsze pytanie może dotyczyć logowania lub zaufania do katalogu. Zanim wstawisz tekst, sprawdź, czy czeka na wiadomość. Następnie wybierz **Wstaw wiadomość**, sprawdź treść na ekranie prowadzącego i użyj **Wyślij**.
4. Przy formularzu przeczytaj zaznaczoną opcję. Użyj strzałek, Tab, Spacji, Enter lub Wróć. Spacja i Enter mogą zatwierdzić działanie. Gdy pytanie wymaga wpisania odpowiedzi, wstaw ją jak wiadomość. Niekiedy już pierwsza litera wybiera odpowiedź. Aplikacja nie rozpoznaje zgody na podstawie treści i nigdy nie wybiera jej za Ciebie. Jeśli ekran jest nieczytelny, zrezygnuj z zatwierdzania.

Skróty obejmują ⌘N dla nowego zadania, ⌘O dla folderu, ⌘R dla odświeżenia, ⌘1 dla rozmów, ⌘2 dla aktywnych sesji, ⌘3 dla historii, ⌘4 dla kolejki i ⌘, dla ustawień. Nawigacja działa z klawiaturą przy włączonej nawigacji klawiaturą macOS. Widoki reagują na zmianę wyglądu systemu.

## Gdzie szukać wyników

- **Rozmowy** przechowują otwarte ekrany w pamięci aplikacji. Jeśli okno jest zamknięte, praca na pierwszym planie może się zakończyć. **Praca w tle** wymaga GNU Screen. Odłącz rozmowę, aby zostawić ją uruchomioną. Wyłączenie komputera może przerwać pracę. Samo odłączenie nie cofa ani nie kończy działań.
- **Aktywne sesje** i **Historia** pokazują wszystkie projekty. Filtruj po nazwie, kluczu, stanie lub ID. Rozwiń dane sesji, kliknij osobę i przejrzyj zadanie, wynik, prośbę o zgodę, błędy i czynności. Kreska oznacza brak pomiaru. Ostrzeżenie o pętli wskazuje serię co najmniej czterech takich samych wywołań w ciągu minuty. Porównaj wyniki przed zatrzymaniem.
- **Pełne operacje na żywo** otwierają w Rozmowach chroniony ekran oryginalnego Parley. Wybierz sesję strzałkami, wciśnij Enter, wybierz agenta i ponownie Enter. Tam dostępne są również wyniki narzędzi, jeśli podał je program. Zamknięcie podglądu nie zatrzymuje zespołu. Zewnętrzny czat na pierwszym planie przyjmuje odpowiedzi wyłącznie w oryginalnym oknie.
- W **Historii** wybierz zakończony zespół, wskaż jego oryginalny folder i użyj **Wznów zespół**. Wymagany jest zapis zespołu i zachowana rozmowa dostawcy. Poproś osobno o kontynuowanie przerwanych zadań. Może to powtórzyć wcześniejsze operacje.
- W **Kolejce usługi** wybieraj gotowe zadania administratora. Zapisz klucz przed wysłaniem. Po utracie odpowiedzi ponów z tym samym kluczem. Nowy klucz może powtórzyć płatną pracę. Dla zlecenia sprawdź stan, wynik i kolejne strony zdarzeń. Dopiero stan „Anulowano” potwierdza koniec próby. „Sprawdź skutki” oznacza brak rozstrzygnięcia. Sprawdź pliki przed następną próbą. Po wyłączeniu usługi można nadal czytać zapisane zdarzenia.
- **Harmonogram** wymaga modelu, interwału i treści. Po dodaniu zadania włącz wykonawcę w tle lub w oknie. Usunięcie wpisu nie zatrzymuje rozpoczętej pracy. Programy wykonują zadania po kolei.
- **Ustawienia** pokazują wersję programu, stan połączenia, obecność pliku LaunchAgent i ustawienie powiadomień wybranego projektu. Jeśli nie można połączyć się z usługą, poproś administratora o sprawdzenie usługi użytkownika, jej zasad i praw dostępu. Powiadomienia zależą od ustawień systemu.

## Usługa i dozwolone zadania

W **Zarządzaj usługą** sprawdź połączenie, start po zalogowaniu oraz stan w macOS. **Zainstaluj** zapisuje konfigurację dla bieżącego konta. **Uruchom** włącza obsługę kolejki od razu. Może to uruchomić płatne zadania. **Zatrzymaj** wyłącza ją do kolejnego uruchomienia lub logowania. **Odinstaluj** usuwa sam wpis automatycznego startu. Wszystkie cztery czynności wymagają potwierdzenia. Po zmianie odczekaj chwilę i kliknij **Sprawdź ponownie**.

Jeśli panel informuje o sprawdzonym skrócie **parley-service**, możesz uruchamiać i zatrzymywać usługę. **Odinstaluj** jest wtedy niedostępne. Parley 0.17.0 usuwa wyłącznie swój oryginalny plik startowy. Aplikacja nie przepisuje pliku ani dowiązania, aby umożliwić usunięcie.

Plik `~/Library/LaunchAgents/org.parley.runtime.plist` musi mieć prawa 0600 i odpowiadać bajt w bajt szablonowi CLI. Jedyna dopuszczona zmiana to bezwzględna ścieżka do `~/.local/bin/parley-service` w pierwszym elemencie `ProgramArguments`. Wtedy pole `program` w załadowanej usłudze musi wskazywać ten sam skrót, a skrót musi należeć do użytkownika i prowadzić wprost do `/opt/homebrew/bin/parley`.

Zarówno przy oryginalnym pliku, jak i przy skrócie aplikacja sprawdza program przed pobraniem szablonu i ponownie po odczycie stanu z macOS. W obu wariantach dopuszcza dwa układy.

- Zwykły plik wykonywalny `/opt/homebrew/bin/parley` i jego katalogi bez zapisu dla grupy i pozostałych osób.
- Dowiązanie Homebrew użytkownika z grupą `admin` (80) i prawami 0755, którego treść to dokładnie `../Cellar/parley/0.17.0/bin/parley`. Tylko katalogi `/opt/homebrew/bin` i `/opt/homebrew/Cellar` mają prawa 0775 i grupę `admin`. Katalog `/opt` należy do roota, a `/opt/homebrew` i podkatalogi od `Cellar/parley` do `0.17.0/bin` należą do użytkownika. Te katalogi mają prawa 0755. Końcowy plik musi należeć do użytkownika, mieć prawa 0555 i jedno dowiązanie twarde.

Inna wersja w ścieżce Homebrew, dodatkowe dowiązanie, ACL przyznająca zapis lub zmiana tożsamości programu podczas kontroli powodują odmowę. Aplikacja porównuje urządzenie, numer i-węzła i czas zmiany metadanych pliku, który otwiera niezależnie od skrótów. Nie zmienia uprawnień. Kontrola dotyczy układu plików i praw dostępu. Nie potwierdza pochodzenia pliku ani nie blokuje równoczesnych zmian przez administratora.

Aby dodać zadanie, poczekaj na zakończenie pracy i zatrzymaj usługę. Wpisz krótkie nazwy projektu i zadania, wskaż zaufany folder, wybierz program i opisz wynik. Pod tym samym projektem używaj tego samego folderu. Nowe zadanie jest przeznaczone dla jednego asystenta z odczytem, bez udostępniania przez MCP. Po zapisaniu uruchom usługę i wybierz zadanie w **Kolejce usługi**. Usunięcie reguły może odebrać dostęp do wcześniejszego wyniku. Nie zmieniaj reguł równocześnie w innym programie.

Gdy operacja jest zablokowana, sprawdź kolejkę i odśwież panel. Przy nieznanym stanie zadania, braku praw, zmienionym pliku startowym albo ręcznie uruchomionej usłudze aplikacja może odmówić działania. Nie próbuje naprawiać praw dostępu. Przy błędzie zatrzymania nie wymuszaj zakończenia procesu. Usługa może nadal pracować.

Konfiguracja znajduje się w `~/.local/state/parley/service/policy.json`. Edytor wymaga prywatnego katalogu, zwykłego pliku właściciela z prawami 0600 i poprawnego schematu do 1 MiB. Zmiany wymagają blokad demona i wykonawcy. Poprzedni plik z treścią zadań pozostaje w tym samym folderze jako `policy.backup-…` z prawami 0600. Kopie nie są automatycznie usuwane. Przy awarii między odłożeniem poprzedniej wersji i publikacją nowej lista może być niedostępna. Jeśli brakuje pliku, a są kopie, edytor zablokuje tworzenie pustej listy. Przed przywróceniem właściwej kopii poproś o pomoc administratora.

## Dane i ograniczenia

Nowe rozmowy domyślnie pomijają pamięć projektu i wymianę między zespołami. To nie blokuje historii programu prowadzącego, zapisu zespołu ani wysyłania danych do dostawców. Modele mogą być płatne. Prowadzący zachowuje własną konfigurację. Aplikacja nie zatwierdza próśb automatycznie i nie udostępnia pola na polecenia powłoki. W prostym trybie przekazuje treść przez standardowe wejście, ogranicza narzędzia i nie udziela zgody na zapis. Ograniczenia narzędzi nie izolują całego systemu ani dodatków dostawcy. Parley wymaga rejestracji MCP i zapisu sesji Pi. Codex może wymagać zaufanego projektu Git. Pytanie z kontekstem ma limit 128 kB, odczyt wyjścia 16 MiB, a czas oczekiwania 30 minut. Wybieraj zaufane projekty, programy i adaptery.

Pamięć, zapisy zespołów, dziennik, kolejka i harmonogram mają osobne zasady przechowywania. W **Pamięci** wybierz **Zarządzaj pamięcią**. Możesz zachować wyniki dla siebie, udostępnić lokalnym asystentom Pi albo wszystkim asystentom. W dwóch ostatnich przypadkach dane mogą pośrednio lub bezpośrednio trafić do innych dostawców. Włączenie pamięci zastępuje ustawienia i resetuje powiązania. Po zmianie uruchom ponownie prowadzącego. Wyszukiwanie semantyczne może pobrać ok. 531 MB. Interaktywna rozmowa trafia do programu przez pseudoterminal. Zapytanie do pamięci i treść dodawanego zadania cyklicznego są argumentami istniejących poleceń, więc mogą być widoczne na liście procesów. Aplikacja nie zapisuje transkrypcji ani logów treści. Nie wpisuj haseł. Odpowiedzi, pamięć i oryginalny ekran mogą zawierać dane prywatne.

Historia pokazuje całość zachowanego indeksu Parley. Nie odtwarza brakujących tur ani historii własnych dostawców. Pełne operacje tracą dostępność po zamknięciu serwera. Parley na żywo zachowuje do 48 operacji, w migawce do 24 skrótów. Czytnik GUI korzysta z tych samych kontroli źródła i maskowania co monitor. Maskowanie jest heurystyczne. Aplikacja nie jest izolacją przed innym procesem tego samego użytkownika.

Ekran rozmowy obsługuje podzbiór sekwencji terminalowych w siatce 100 × 30 i do 500 wierszy przewijania. Nietypowe kolory, złożone znaki, animacje i formularze mogą wyglądać inaczej. Programy dostawców mogą wyświetlać treści angielskie. Bez obsługi wklejania wiersze są łączone spacjami. Zmiana tekstu ekranu przy potwierdzaniu blokuje wysyłkę. Jeśli ekran stale się zmienia, trzeba zaczekać. Wysyłka nie jest atomową transakcją z programem prowadzącym. Nie wszystkie programy obsługują formularze MCP. Okno jest przeznaczone do obsługi zaufanych CLI.

## Opcjonalna próba odbiorowa

Osobne narzędzie [parley-check](../target/parley-check) jest poza pakietem aplikacji. Uruchom w katalogu głównym projektu tylko wybraną linię. Trzy pierwsze warianty uruchamiają rzeczywisty program dostawcy na Twoim koncie i mogą powodować opłaty. Nie wymagają działającej usługi. Przy braku narzędzia zbuduj je przez `./desktop/build.sh check`.

```bash
./target/parley-check --opt-in codex
./target/parley-check --opt-in claude
./target/parley-check --opt-in pi
./target/parley-check --opt-in service
./target/parley-check --opt-in diagnose
./target/parley-check --opt-in monitor
```

Każde wywołanie wykonuje jedną próbę. Warianty modelowe tworzą odrębne puste repozytorium bez historii w `target/scratch/probe-…` i sprzątają je po zakończeniu. Nie przyjmują własnego pytania, ścieżki ani modelu. Pi używa `meta/muse-glimmer-1.5` w LM Studio. Codex i Claude używają ustawień domyślnych modelu. Jedyna wiadomość brzmi „Nie używaj żadnych narzędzi. Odpowiedz wyłącznie PARLEY_DESKTOP_OK.” Narzędzie korzysta z produkcyjnego trybu pytań. Odrzuca wykryte użycie narzędzi, ale sama prośba nie gwarantuje wyłączenia wszystkich możliwości dostawcy. Program prowadzący może zachować własną historię.

Wariant **service** sprawdza jedynie połączenie i wersję protokołu przez `service status`. Wariant **diagnose** wywołuje tylko `Client.diagnose()`. Sprawdza plik startowy względem szablonu uzyskanego w trybie podglądu oraz odczytuje stan z `launchctl print`. Zwraca `PASS` wyłącznie wtedy, gdy zarówno `installed`, jak i `loaded` są prawdziwe. Nie sprawdza gniazda usługi, nie uruchamia jej i niczego nie instaluje. Dlatego `service` i `diagnose` mogą mieć różne wyniki. Wariant **monitor** pobiera z czytnika tylko liczbę sesji w pełnym indeksie. Zero jest prawidłowe. Żaden z tych wariantów nie uruchamia modelu. Liczba, opisy sesji, odpowiedzi i komunikaty programów nie są wypisywane.

Wynik to `PASS` z kodem 0 albo `FAIL` z kategorią i kodem 1. Kategorie `arguments`, `cli` i `scratch` oznaczają błędne wywołanie, problem z Parley lub katalogiem roboczym. `trust` oznacza odmowę zaufania Codexa, `provider` błąd programu, `limit` limit czasu lub rozmiaru, `response` niepoprawny format, `answer` inną odpowiedź, a `tools` oznaki użycia narzędzi. `service` dotyczy połączenia, `diagnose` braku instalacji, braku załadowania lub odmowy weryfikacji pliku i programu, a `monitor` braku lub niepełnego odczytu indeksu.

## Dla programisty

Z katalogu głównego projektu wykonaj poniższe polecenia. Wystarczą CommandLineTools Swift 6.4, systemowe biblioteki macOS i Rust z lokalnymi zależnościami z Cargo.lock. Brak zależności SwiftPM, Xcode i pobierania paczek. Budowanie nie uruchamia usługi. Skrypt testów wymaga zainstalowanego Parley 0.17.0 i możliwości utworzenia gniazda Unix.

```bash
./desktop/build.sh
./desktop/test.sh
codesign --verify --deep --strict --verbose=2 target/Parley.app
```

Wynik to [target/Parley.app](../target/Parley.app). Wersja testowa jest osobnym programem kompilowanym z FIXTURE. Testy tworzą nowy prywatny HOME w target/f.XXXXXX, ustawiają PATH z atrapami i ograniczają wykrywanie monitorów do fikstury. Zmiany konfiguracji obejmują tylko fikcyjne pliki. Testy administracji używają wyłącznie atrap launchctl i zarządzania usługą. Osobny test kolejki uruchamia lokalny proces Parley na fiksturze, kończony przez trap. Programy Parley tworzą własne standardowe pliki pracy pod /tmp dla unikalnych kluczy projektów. Test nie uruchamia modeli, nie wysyła powiadomień ani nie używa rzeczywistego Screen. Nie uruchamiaj samodzielnie binarki testswift poza skryptem.

Renderowanie wykorzystuje NSHostingView w niewyświetlanym oknie, z fikcyjnymi danymi. Nie odczytuje obrazu pulpitu. [PNG w target/render](../target/render) obejmują pierwsze kroki, powrót, oba tryby zadania, gotową odpowiedź, komunikat o zaufaniu, panel usługi, reguły, historię w obu wyglądach, rozmowę, kolejkę, harmonogram i pomoc. Pomiar obejmuje dziesięć odczytów ciepłego indeksu, serializację Rust i dekodowanie Swift. Nie mierzy działania modeli ani czasu rysowania wszystkich wierszy.

Dodatkowe kontrole i zakres integracji opisuje [macierz parytetu](PARITY.md).
