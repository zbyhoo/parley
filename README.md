# Parley

Jeden czat z koordynatorem i drzewo podagentów. Uruchom `parley` w katalogu
projektu. Wybierz numer albo nazwę CLI i zatwierdź Enterem. `q` zamyka menu.
Możesz też od razu uruchomić wybranego koordynatora.

```bash
parley codex
parley claude
parley pi
```

**Uruchomienie przez Parley oznacza wybór pracy zespołowej.** Domyślnie
koordynator tylko zarządza. Ustala z Tobą cel, dzieli pracę, dobiera agentów
Parley, modele i effort. W zleceniu opisuje cel i problem. To agent czyta
i przeszukuje kod, ustala przyczynę, szuka informacji w sieci, wprowadza
zmiany, uruchamia testy i próby. Przeglądy i poprawki po nich też wykonują
agenci. W monitorze widać tylko agentów Parley, dlatego koordynator
ma unikać wbudowanych podagentów swojego CLI.

Koordynator czeka na raporty, porównuje je, rozstrzyga wątpliwości lub
odsyła sprawę do agentów i przekazuje Ci wyniki. Weryfikację raportu zleca
innemu agentowi. Wyraźnie zaznacza, czego nikt nie sprawdził.

**W zwykłej sesji różni dostawcy domyślnie współpracują od badań po przegląd kodu.**
Gdy warto zbadać problem lub przygotować plan i dostępne są co najmniej dwa
odpowiednie CLI, ich agenci dostają to samo pytanie i wspólny opis zadania.
W rundzie `independent` równolegle i niezależnie zbierają ustalenia lub
proponują plany. W rundzie `consult` porównują je i wzajemnie podważają
swoje wnioski. Koordynator pokazuje, w czym agenci się zgadzają, gdzie się
różnią i czego nie potwierdzili. Z propozycji układa jeden plan, uzasadnia
wybory i przedstawia Ci istotne decyzje oraz otwarte pytania. Przed wdrożeniem
plan sprawdza agent z innego CLI niż główny autor. Przy małych, oczywistych
zadaniach koordynator pomija te etapy.

**Wdrożenie domyślnie przebiega równolegle.** Niezależne części koordynator od razu
zleca różnym wykonawcom. Każdemu przydziela osobne pliki lub zakres
odpowiedzialności. Do kolejki jednego agenta trafiają tylko kroki zależne
od poprzednich. Małe lub niepodzielne zadanie wykonuje jeden agent.
Jeśli prosisz tylko o utworzenie zespołu, agenci czekają bez zadań.

**W zwykłej sesji zmiany w kodzie domyślnie sprawdza agent z innego CLI niż autor.**
Przy większych lub ryzykownych zmianach koordynator zleca niezależne
recenzje agentom z kilku innych CLI, jeśli są dostępne, najlepiej równolegle.
Gdy kod pisali agenci różnych dostawców, wzajemnie sprawdzają swoje części.
Uwagi wracają do autorów, a recenzenci ponownie sprawdzają poprawki.
Drobną zmianę można pominąć w przeglądzie. Jeśli nie można skorzystać
z innego CLI, koordynator zleca przegląd osobnemu agentowi tego samego CLI
i informuje Cię o tym. Dla każdej roli sprawdza limity dostawców i jawnie
wybiera model oraz obsługiwany poziom effortu.

W zwykłej sesji koordynator może przekazać innemu dostawcy tylko ustalenia,
plany i zmiany potrzebne do współpracy w tym samym projekcie. Pozostałe
raporty i różnice w kodzie wymagają Twojej zgody.

**W trybie `--private` koordynator nadal zleca pracę równolegle, domyślnie
u jednego dostawcy.** Przed włączeniem innego dostawcy lub przekazaniem
raportów albo różnic w kodzie musi uzyskać Twoją wyraźną zgodę, także
w tym samym projekcie. Samo uruchomienie Parley nie oznacza takiej zgody.
Twoje polecenia i ograniczenia dotyczące prywatności i kosztów zawsze mają
pierwszeństwo.

Koordynator sam prowadzi rozmowę, odpowiada na proste pytania i może wykonać
jeden szybki odczyt niezbędny do napisania zlecenia. Jeśli żaden dostępny
agent nie może wykonać jakiegoś kroku, koordynator wyjaśnia powód w jednym
zdaniu i sam wykonuje tylko ten krok. Możesz też wprost zlecić mu pracę samodzielną.

**Żeby pracować bez agentów**, napisz np. „Zrób to sam, bez agentów” albo
„W tej sesji nie używaj agentów”. Twoje ograniczenia kosztu mają
pierwszeństwo. Delegowanie nie rozszerza zakresu zlecenia. Działania
nieodwracalne lub publiczne nadal wymagają Twojej zgody. Rola koordynatora
wynika z instrukcji i nie blokuje jego narzędzi.

Każdy start tworzy nową sesję z własnym krótkim ID i serwerem MCP. W Rex i Herdr
Parley otwiera po prawej monitor tej sesji, zostawiając fokus w czacie. Dotyczy
to także wyboru z menu i `parley resume`. Automatyczny monitor kończy pracę
razem z koordynatorem. Możesz zamknąć sam monitor klawiszem `q`.

```bash
parley codex --no-monitor
parley claude --no-monitor --model MODEL
parley --no-monitor          # wybór koordynatora bez otwierania panelu
```

W innych terminalach i przy przekierowanym wejściu lub wyjściu Parley
pomija podział. Gdy nie uda się otworzyć panelu, czat nadal się uruchomi.
Opcję `--no-monitor` podaj przed separatorem `--`. Kolejne
argumenty trafiają do CLI, np. `parley claude --model MODEL`. Codex dostaje
konfigurację na czas procesu, Claude Code parametry MCP i ID rozmowy, a Pi
tymczasowe rozszerzenie z `registerMcpServer`. Wymagane są wersje CLI
obsługujące te funkcje. Parley nie zmienia globalnych ustawień ani plików
konfiguracyjnych w projekcie. Antigravity i adaptery tekstowe pełnią rolę
podagentów. Stary tryb osobnych terminali został usunięty.

### Dostępność CLI i modeli

`parley` sprawdza prawo wykonania w `PATH` i odczytuje lokalne katalogi.
Menu i `parley models` nie uruchamiają modeli. Wysyłają najwyżej jedno zapytanie,
`GET {baseUrl}/models` do lokalnego serwera LM Studio z konfiguracji Pi, na
adres `localhost` lub IP loopback. Inne adresy są pomijane, bez zapytań DNS.
Przy przekierowaniu wejścia albo wyjścia lista jest wypisywana bez czekania
na wybór.

```bash
parley models             # CLI, role i znane identyfikatory
parley models --json      # także źródła, effort i informacja o instalacji
parley models --refresh   # wymusza odświeżenie przez agy models
```

Źródłami są `models_cache.json` Codexa, ostatni dostępny katalog
`cache/model-catalog` Claude Code, ustawienia LM Studio w Pi i `adapters.json`.
Parley odczytuje katalogi Codexa i Claude przy każdym wywołaniu `models`.
Pola `source` i `age_seconds` podają źródło i wiek pliku w sekundach.
Brak pliku oznacza nieznany wiek.

Narzędzie `models` i polecenie `parley models --json` opisują narzędzia
agentów w polach `shell`, `network`, `web_search` i `write`. Claude i Pi
dostają tylko narzędzia plikowe, bez powłoki i narzędzi sieciowych.
Antigravity ma zablokowane polecenia i narzędzia do obsługi URL.
Do testów wymagających powłoki nadaje się Codex, o ile pozwalają na to
jego konfiguracja i piaskownica. Parley nie sprawdza łączności agentów.
Pole `write` oznacza obsługę edycji. Faktyczny zapis zależy od uprawnień.

Przy starcie koordynatora Parley odświeża katalog Antigravity w tle.
Gdy brakuje katalogu albo ma już dobę, `models` w MCP i w terminalu
uruchamia `agy models` z limitem dwóch sekund. Udany odczyt zastępuje
`~/.config/parley/agy-models.json`. Po błędzie pozostaje ostatni dobry zapis.
Limit dotyczy tylko odczytu katalogu. Agenci pracują bez limitu czasu.
Obecność programu nie potwierdza logowania ani dostępu do danego modelu.
Brak danych nie blokuje podania ID ręcznie.

Pole `available` w `parley models --json` dotyczy tylko Pi. Wartość `true`
oznacza, że LM Studio udostępnia model znany Pi, a `false`, że serwer jest
wyłączony lub nie ma takiego modelu. Brak pola to stan nieznany, np. inny
adres albo brak czytelnej odpowiedzi w ciągu około sekundy. Wtedy Parley
nie blokuje Pi. Pi jako koordynator pozostaje dostępny w każdym przypadku.

### Limity dostawców

```bash
parley quota
parley quota --json
```

Polecenie odświeża limity i pokazuje ostatnie dostępne dane. Sesje tego
samego użytkownika współdzielą odczyty. Parley sprawdza limity w tle przy
starcie serwera zespołu, przy wywołaniu `models` i po turach agentów. Odpytuje każdego
dostawcę najwyżej raz na pięć minut, również przy ręcznym wywołaniu.

| CLI | Źródło |
|---|---|
| Antigravity | `agy usage --json`. Okna mają nazwy grup modeli z odpowiedzi AGY. |
| Codex | `codex app-server`, metoda `account/rateLimits/read`. |
| Claude | Zdarzenia `rate_limit_event` ze strumienia pracującego agenta, z osobnym procentem dla okien 5 h i 7 dni. Bez zgłoszenia limit pozostaje nieznany. |
| Pi | Lokalny LM Studio, bez limitu dostawcy. |

CLI dostawcy może użyć swojej sesji i połączyć się z siecią. Odczyt limitów
nie wysyła zadania do modelu. Parley nie czyta poświadczeń. W katalogu
`~/.local/state/parley/quota/` przechowuje pomiary, czasy, nazwy grup modeli
i stałe kody przyczyn nieudanego odczytu. Nie zapisuje surowych odpowiedzi,
danych konta, projektu ani rozmowy. Ten sam zapis służy też sesjom prywatnym.

Wynik narzędzia MCP `models` zawiera przy każdym CLI pole `quota`.
`age_seconds` wewnątrz tego pola oznacza wiek pomiaru limitu. Okna w
`windows` podają zakres, pozostały procent i czas odnowienia, jeśli są
znane. `read_at_ms` i `resets_at_ms` to milisekundy od epoki Unix.
Stan `ok` oznacza aktualny odczyt, `stale` nieaktualny, `unknown` brak
wiarygodnych danych, a `local` pracę lokalną. Nieznany limit nie oznacza
pełnej puli.

Koordynator uwzględnia pozostały limit i termin odnowienia. Rozdziela pracę
między dozwolonych dostawców i oszczędza tych z małym zapasem. Gdy w jednym
z aktualnych okien zostaje najwyżej 10%, serwer dołącza `quota_warning`
do wyniku `spawn`, `send` lub `wait` dla tego CLI. Ostrzeżenie pojawia się
raz na dostawcę, dopóki serwer nie zobaczy poprawy. Koordynator informuje
Cię o sytuacji i proponuje inne CLI. Twój wybór ma pierwszeństwo.
Parley nie blokuje pracy ani nie przełącza dostawcy automatycznie.

Monitor lokalny i globalny pokazują wspólne odczyty bez uruchamiania CLI.
W wąskim oknie pierwszeństwo ma najmniejszy pozostały procent. Szczegóły
znajdziesz w lokalnym widoku `4` i w migawkach `--once`.

## Pamięć i prywatność w wersji 0.12.0

Pamięć projektu i wyszukiwanie semantyczne działają domyślnie. Od pierwszej sesji Parley zapisuje nowe pytania i odpowiedzi.
Powiązane fragmenty może przekazać używanym CLI, również zewnętrznym dostawcom.
Aby pominąć to dla jednej sesji, dodaj `--private`.

```bash
parley codex --private
```

Przy pierwszym uruchomieniu Codex może poprosić o zatwierdzenie hooków.
Otwórz `/hooks` w czacie i sprawdź polecenia `team hook codex` lub
`team hook codex --role-only`. Bez zatwierdzenia nie ma przypomnienia
przy każdym pytaniu ani zapisu tur koordynatora przez te hooki.

Parley przekazuje rolę zarządcy przez MCP, a w interaktywnym Codexie również
przez `-c developer_instructions`. Dotyczy to też `exec`, `--private` i wznowień.
Razem z rolą przekazuje zasady obsługi pytań agentów, także bez zatwierdzonych
hooków. Dołącza je do ostatniej jawnej opcji `developer_instructions` z CLI.
Gdy jej nie ma, Parley szuka instrukcji kolejno w `$CODEX_HOME/<nazwa>.config.toml`,
w starszej sekcji `[profiles.<nazwa>]` i w ustawieniach głównych `config.toml`.
Profil wybierasz przez `-p`, `--profile` lub klucz `profile`. Pliki użytkownika
mogą być dowiązaniami do zwykłych plików.

Przy `--ignore-user-config` Parley pomija bazowy `$CODEX_HOME/config.toml`.
Nadal sprawdza projekt i opcje CLI. Jeśli jawnie wybierzesz profil, Parley
uwzględni jego instrukcje w argumentach procesu, choć sam Codex 0.180.0
z tą flagą pomija również plik profilu.

Połączony tekst jest widoczny w argumentach procesu. Pliki konfiguracji
pozostają bez zmian. Gdy wybór instrukcji jest niepewny, np. przy ustawieniach
projektu, wielowierszowym TOML lub nazwie profilu z separatorem ścieżki,
Parley ostrzega i pozostawia obsługę ustawień Codexowi. Wtedy bez zatwierdzonych
hooków koordynator może nie dostać pełnej roli.

Status pamięci oraz ostatnie pary pytań i odpowiedzi sprawdzisz przez
`parley memory status` i `parley memory recent`.

### Projekt i monitor

W lokalnym monitorze (`parley monitor --local` lub `parley monitor ID`) klawisze 1–5 przełączają widoki. Kolory pochodzą z terminala.

| Klawisz | Widok |
|---|---|
| 1 | Zespół w wybranej sesji, drzewo, aktywność, pytania i błędy |
| 2 | Zespoły w tym katalogu, ich CLI, modele, effort i ostatnie czynności |
| 3 | Ostatnie operacje podagentów wybranej sesji, najnowsze na górze |
| 4 | Limity dostawców i statystyki podagentów z dzienników projektu |
| 5 | Historia projektu. Naciśnij `/`, wpisz tekst i zatwierdź Enterem. Strzałki wybierają wynik, Enter otwiera pełną turę i wraca do listy. |

`parley stats` oraz `parley stats --json` grupują zakończone procesy według
CLI, modelu i effortu. Używają wartości podanych przez CLI, a jeśli ich brakuje,
ustawień roli. Liczą czas, wyniki procesów, wywołania narzędzi i raportowane
tokeny. Liczba zakończonych procesów nie mierzy jakości odpowiedzi. Brak
dziennika lub raportów ogranicza zakres statystyk. W starszych zapisach
i dziennikach sumy dla wznowionych rozmów Codexa i AGY mogą być zawyżone.
Parley nie przelicza ich wstecz.

Koordynatorzy uruchomieni przez Parley w tym samym katalogu mogą korzystać
z dodatkowych narzędzi MCP.

| Narzędzie | Działanie |
|---|---|
| `activity` | Pokazuje ID, statusy i ostatnie zgłoszone pliki. Opcjonalne filtry `file` i `session`. |
| `message` | Wysyła krótką wiadomość do koordynatora innego aktywnego zespołu. Pola `session` i `message`. |
| `inbox` | Pokazuje maksymalnie 10 wiadomości. `ack` z numerem wiadomości potwierdza odbiór i usuwa ją ze skrzynki. |
| `stats` | Statystyki historyczne modeli w tym katalogu. |

Przy starcie tury koordynator może dostać wiadomości z kolejki i informację
o innych zespołach. Podagenci dostają krótki opis aktywności przy przydziale
pracy. Widoczność plików zależy od zdarzeń CLI. Edycje przez powłokę mogą
pozostać niewidoczne. Parley nie blokuje plików ani nie tworzy worktree.

Wiadomości mogą dotrzeć do innego dostawcy. Nie przyznają uprawnień, nie
uruchamiają tur i nie budzą bezczynnej sesji. Wiadomości zostają w skrzynce
do potwierdzenia odbioru przez `inbox` z `ack`. Podpowiedź w czacie zawiera
tylko podgląd. Inne zespoły nie dostają promptów ani odpowiedzi
przez `activity`. Monitor użytkownika ma szerszy widok.

Opcja `--private` pomija współdzielenie aktywności, skrzynkę, rejestrowanie
zdarzeń i pamięć projektu. Ten wybór zostaje w zapisie do wznowienia.
W tym trybie hooki Claude Code i Codexa przekazują tylko stały tekst roli
przy starcie i przypomnienie przy pytaniu. Rozszerzenie Pi dodaje rolę
do instrukcji każdej tury bez wywoływania hooków projektu.
Lokalny monitor, zapis zespołu, natywne historie CLI i dziennik diagnostyczny
działają osobno.
To izolacja w protokole Parley. Procesy działające z prawami tego samego
użytkownika mogą mieć dostęp do tych samych plików.

### Pamięć projektu

Bez konfiguracji Parley automatycznie zapisuje tury i podpowiada agentom
kontekst z bieżącego katalogu. Zapisane wcześniej ustawienia mają pierwszeństwo.
`enable` zastępuje ustawienia projektu i resetuje listę powiązań.
Istniejące tury pozostają. Opcje poniżej służą do zmiany domyślnego zachowania.

```bash
parley memory disable                # trwale wyłącz pamięć w tym projekcie
parley memory enable                 # przywróć ustawienia domyślne
parley memory enable --local-only    # zapis i odczyt tylko przez użytkownika
parley memory enable --share-local   # podpowiedzi tylko dla podagentów Pi z LM Studio
parley memory enable --no-semantic   # tylko wyszukiwanie tekstowe, nadal z podpowiedziami
```

Udostępnianie pozwala umieszczać fragmenty historii w kolejnych promptach.
W trybie `--share-local` Parley sprawdza w pliku `models.json` Pi adres
`baseUrl` dostawcy `lmstudio` oraz adres wybranego modelu. Model bez własnego
adresu dziedziczy adres dostawcy. Oba adresy muszą wskazywać przez HTTP lub
HTTPS na `localhost` albo adres pętli zwrotnej, np. `127.0.0.1` lub `[::1]`.
Brak jednoznacznego wpisu modelu, adres zdalny lub LAN, brak adresu dostawcy
i nieczytelna konfiguracja wyłączają podpowiedzi.
Także w trybie `--share-local` odpowiedź Pi może zawierać te dane i trafić
do zewnętrznego koordynatora. Jeśli dane nie powinny opuścić komputera,
używaj zapisu bez udostępniania lub wyłącznie lokalnych modeli.

Zapis obejmuje nowe publiczne pytania i odpowiedzi koordynatora, zadania
i końcowe odpowiedzi trwałych podagentów oraz wiadomości między zespołami.
Zadania i odpowiedzi mogą same zawierać kod, sekrety i cytaty z narzędzi.
Baza nie jest szyfrowana. Parley nie importuje plików historii CLI ani nie
indeksuje osobno ukrytego rozumowania, pełnych strumieni narzędzi czy diffów.
Przerwana tura lub brak odpowiedzi w zdarzeniu może oznaczać lukę w historii.

Codex i Claude dostają konfigurację hooków procesu. Pi korzysta z tymczasowego
rozszerzenia. Odpowiedzi podagentów pochodzą ze strumieni JSON. Dla koordynatora
w trybie `--share` dostępne są `memory_recent`, `memory_search`, `memory_read`
i `memory_context`. Po zmianie trybu uruchom ponownie koordynatora, aby
odświeżyć listę narzędzi. Wyłączenie pamięci od razu blokuje kolejne odczyty MCP.

```bash
parley memory status
parley memory recent
parley memory search "odświeżanie terminala"
parley memory read 12                 # pełne pytanie i odpowiedź
parley memory context 12              # również sąsiednie tury tej roli
parley memory link ../lmtop           # jednostronne połączenie z innym projektem
parley memory unlink KLUCZ            # klucz zwraca link lub status
parley memory index                   # uzupełnij brakujące wektory
parley memory disable                 # zatrzymaj zapis i odczyt
parley memory forget ID_ZESPOŁU
parley memory clear --yes             # usuń tury i indeksy tego projektu
```

Można powiązać katalogi z włączoną pamięcią. Odczyt przez model
wymaga udostępniania w obu projektach (domyślny tryb `--share`). Wynik z innego projektu ma identyfikator
`KLUCZ:ID`. Usunięcie pamięci nie usuwa historii samego CLI, zapisów do
wznowienia, skrzynki ani danych, które model już otrzymał.

Wyszukiwanie tekstowe SQLite FTS5 działa od pierwszej tury. Przy starcie
pierwszej sesji Parley pobiera w tle wspólny dla projektów tokenizer i wagi [Potion Multilingual 128M](https://huggingface.co/minishlab/potion-multilingual-128M)
(około 531 MB, sprawdzane sumy SHA-256). Wymaga `curl` i `shasum` na macOS
lub `sha256sum` na Linuksie. Po pobraniu Parley automatycznie indeksuje
także tury zapisane w trakcie pobierania. Pole `model_status` w `parley memory status`
pokazuje stan modelu. Po błędzie pobierania (`retry_later`) Parley ponowi próbę
przy kolejnym uruchomieniu sesji lub zapisie tury po upływie 15 minut.
`parley memory index` pozwala ręcznie ponowić próbę wcześniej. Prototyp
stosuje uproszczoną tokenizację najdłuższym prefiksem, średnią wektorów
statycznych i łączy ranking podobieństwa cosinusowego z BM25 przez RRF.
Wyniki mogą się różnić od oryginalnego tokenizera. Automatyczna podpowiedź
czeka na wyszukiwanie do 45 ms. Przy przekroczeniu budżetu praca trwa dalej.
Inspiracja architekturą pamięci pochodzi z [Nimroda](https://github.com/danilofalcao/nimrod).
Kod Parley jest osobną implementacją w Rust.

Dane projektu znajdują się w `~/.local/state/parley/projects/<klucz>/`
w prywatnym katalogu. Wspólne pliki modelu są w `~/.local/state/parley/models/`.
Potrzebna jest systemowa biblioteka SQLite z FTS5 i JSON. Na Linuksie do
kompilacji zainstaluj również pakiet deweloperski SQLite.

### Usługa użytkownika i odbiór zdarzeń

Usługa jest opcjonalna. Wystarcza jedna instancja na użytkownika. Samo
nasłuchiwanie, odczyt stanu i oczekiwanie nie uruchamiają modeli. Zadania
z kolejki uruchamiają osobne zespoły w katalogach wskazanych przez użytkownika.
Interaktywny czat i jego serwer MCP nadal należą do uruchamiającego je CLI.

Po zbudowaniu przez `cargo build --offline` można sprawdzić działanie bez
instalacji. W przykładach `parley` oznacza ścieżkę do tej samej binarki,
np. `./target/debug/parley`.

```bash
parley service run                     # pierwszy terminal
parley service status                  # drugi terminal
parley service history                 # do 100 ostatnio zmienionych zadań
parley service install --dry-run macos
parley service install --dry-run linux
parley service status --dry-run
parley service uninstall --dry-run
```

#### Dopuszczenie projektu

Pierwszy start tworzy katalog `~/.local/state/parley/service` z prawami
`0700`. Domyślnie żaden projekt nie jest obserwowany i nie ma zadań do
uruchomienia. Aby je dopuścić, utwórz tam prywatny plik `policy.json`
z prawami `0600`. Wstaw pełną ścieżkę z `pwd -P`. Przykład używa
lokalnego Pi, wymaga działającego LM Studio i dostępnego modelu.

```json
{
  "demo": {
    "path": "/pełna/ścieżka/projektu",
    "observe": true,
    "tasks": {
      "przeglad": {
        "mcp": "read",
        "agents": [
          {"name": "opis", "backend": "pi", "model": "ID_MODELU", "effort": "medium", "task": "Sprawdź README."},
          {"name": "testy", "backend": "pi", "model": "ID_MODELU", "effort": "medium", "task": "Oceń pokrycie testami."}
        ]
      }
    }
  }
}
```

Możesz włączyć samo `observe` bez `tasks`. Zadanie `agents` ma ustaloną
listę agentów, treść oraz wbudowane CLI (`pi`, `codex`, `claude`, `agy`).
Dla każdego agenta wybierz `model` oraz `effort` z `parley models --json`.
Pomiń effort tylko wtedy, gdy katalog potwierdza brak obsługi. Przed wysłaniem
zastąp `ID_MODELU` rzeczywistym identyfikatorem i sprawdź dostępne poziomy.
Niepełne zlecenie zostanie odrzucone. Starsze wpisy w kolejce z brakami kończą
się przed uruchomieniem CLI. Przyczynę pokaże `parley service result ID`.
Praca odbywa się w trybie odczytu, bez przekazywania
zgód z innych sesji, delegacji ani dowolnych adapterów. Ograniczenia narzędzi
egzekwuje dane CLI. Używaj zaufanych projektów i programów. Zlecenie pracy
może zużyć płatne tokeny i przekazać treści dostawcy.

```bash
parley service submit demo przeglad zlecenie-001
parley service status ID
parley monitor --once ID               # z katalogu projektu, podczas pracy
parley service result ID               # odpowiedzi tylko dla lokalnego CLI
parley service cancel ID               # anulowanie wyłącznie zlecenia kolejki
```

Kolejka wykonuje zespoły kolejno. W ramach jednego zespołu agenci mogą
pracować równolegle. Zachowaj klucz zlecenia przed wysłaniem. Ponowne
wysłanie tego samego zestawu z tym samym kluczem zwraca poprzednie ID.
Zmiana specyfikacji pod tym kluczem powoduje odmowę. Usługa sprawdza
politykę również przed wykonaniem. Cofnięcie dostępu nie przerywa już
działającego procesu. Po awarii uruchamiają się tylko pozycje `queued`.
Żywy wykonawca może dokończyć pracę i zapisać wynik mimo restartu demona.
Po utracie wykonawcy bez potwierdzonego wyniku zobaczysz `uncertain`.
Sprawdź możliwe skutki przed świadomym zleceniem pracy z nowym kluczem.
Zadanie wymagające decyzji nie dostaje automatycznej zgody. Klucz jest
unikalny w obrębie pary projekt i zadanie. Używaj liter ASCII, cyfr, `_`
i `-`, do 128 znaków, bez początkowego `-`. Anulowanie wykonywanego
zadania jest asynchroniczne. Dopiero `cancelled` potwierdza zakończenie
próby. Anulowanie nie cofa wcześniejszych skutków.

#### Hermes i jedno zadanie z zapisem

W prywatnym `policy.json` możesz zamiast `agents` wybrać `coordinator`.
Przykład dopuszcza jedną konkretną pracę w osobnym, zaufanym worktree.
Wstaw dokładną ścieżkę z `pwd -P` i dostosuj treść przed uruchomieniem.

```json
{
  "demo": {
    "path": "/home/anna/worktrees/demo-docs",
    "tasks": {
      "popraw-readme": {
        "mcp": "submit",
        "coordinator": {
          "write": true,
          "prompt": "Popraw literówki tylko w README.md. Poproś przez parley_team o konsultację tylko do odczytu i poczekaj na wynik. Nie wykonuj commitów. Podsumuj zmiany."
        }
      }
    }
  }
}
```

Wymagane są `write: true` i niepusty `prompt`. Mieszanie obu typów zadań,
obce pola i ścieżki przez dowiązania powodują odmowę. Katalog roboczy
powinien być oddzielony od stanu i konfiguracji Parley, katalogu Codexa
oraz binarek. Usługa sprawdza ponownie politykę i tożsamość katalogu przed
startem. Użyj oddzielnego worktree dla każdej równoległej pracy.
Kolejka działa szeregowo. Gdy w tym samym katalogu działa interaktywny
koordynator tej wersji Parley, próba zapisu kończy się stanem `denied`.
Podczas zapisu Parley odmówi też otwarcia w nim interaktywnego czatu.
Blokada dotyczy dokładnego katalogu, nie obejmuje edytorów, innych
podkatalogów ani programów uruchomionych poza Parley.

Uruchom usługę niezależnie od Hermesa. Jako lokalny serwer MCP stdio
w Hermesie ustaw pełną ścieżkę do Parley oraz argumenty
`["service", "mcp", "--submit"]`. Przykładowe parametry `tools/call`

```json
{"name":"submit","arguments":{"project":"demo","task":"popraw-readme","key":"docs-001"}}
```

Zapisz zwrócone `id`. Hermes może zamknąć połączenie od razu. Po ponownym
połączeniu wywołaj `status` z `{"id":"ID"}` lub `events` z
`{"id":"ID","cursor":0}` i zachowaj zwrócony kursor. Gdy połączenie
urwie się przed otrzymaniem ID, ponów identyczne zgłoszenie z tym samym
kluczem. Hermes nie podaje promptu, komendy, ścieżki, modelu ani opcji.
Wynik i anulowanie są dostępne lokalnie przez `parley service result ID`
i `parley service cancel ID`.

Wykonawca usługi trzyma wyłączną blokadę katalogu i uruchamia `codex exec`
bez terminala Hermesa, z tą samą prywatną konfiguracją Parley co
`parley codex --private --no-monitor exec`. Przekazuje prompt na stdin i używa
`--sandbox workspace-write`, `--ephemeral` oraz polityki zatwierdzania
`never`. W ustawieniach sandboxa wyłącza sieć i dodatkowe katalogi zapisu,
w tym `/tmp` i `TMPDIR`. Prawo zapisu dotyczy koordynatora. W jego zwykłym serwerze
`parley_team` konsultanci mają tylko odczyt, także gdy rola prosi o zapis. Domyślny zapis
zespołów interaktywnych tu nie działa. Ten serwer nie zapisuje też sesji
do wznowienia. To osobny serwer od adaptera Hermesa. Potrzebujesz
skonfigurowanego Codexa w PATH usługi. Konsultacje mogą uruchamiać inne
lokalnie skonfigurowane CLI. Używaj zaufanych konfiguracji i adapterów.
Uruchomienie może przekazać dane dostawcom i zużyć płatne tokeny.

`coordinator_finished` wymaga udanego wyjścia, końcowej odpowiedzi,
`turn.completed` oraz potwierdzenia zamknięcia zespołu bez zaległej
pracy dla każdego uruchomienia serwera. Jeśli po wyjściu Codexa nadal
działa jego grupa procesów lub potomek trzyma blokadę, usługa po dwóch
sekundach zgłasza `uncertain`, także przy anulowaniu. Taki proces może
nadal blokować kolejkę. Sprawdź zmiany w katalogu. Ten stan potwierdza zakończenie
tury, ale nie poprawność zmian. Brak potwierdzenia zespołu daje
`uncertain`. Prompt i odpowiedź pozostają w prywatnej bazie kolejki.
Adapter i dzienniki usługi ich nie wyświetlają.

#### Hermes i interaktywne wznowienie

Po włączeniu obserwacji otwórz `parley resume ID_ZESPOŁU`. Zwykłe hooki
muszą działać, w Codexie może być potrzebna akceptacja w `/hooks`.
Tryb `--private` pomija obserwację. Polecenia działają też w drugim
terminalu lub panelu Rex. Zamknięcie podglądu albo klienta nie zatrzymuje
zespołu. Do odłączania interaktywnego terminala używaj nadal
`parley resume ID_ZESPOŁU --background` oraz `attach` i `detach`.

```bash
parley wait --json --id ID_ZESPOŁU --cursor 0 --timeout 0
parley wait --json --id ID_ZADANIA --cursor 17 --timeout 25
```

Każdy zarejestrowany prompt dostaje własne `id`. Pierwszy odczyt po ID
zespołu pozwala znaleźć ten identyfikator w `events`. Dla konkretnego
zadania zacznij od zera lub jego własnego `seq` (w przykładzie 17).
Po przetworzeniu odpowiedzi zapisz `cursor` razem z użytym ID. Odczyt
zwraca do 100 zdarzeń o większym `seq` i bieżący `status`. Po pełnej stronie
pobierz kolejną z nowym kursorem. Pole `terminal` wskazuje koniec konkretnego
zadania. Strumień zespołu pozostaje otwarty dla kolejnych promptów. Odczyt
`wait` korzysta z SQLite tylko do odczytu i działa również bez demona.
Po rozłączeniu wznów z ostatnim zapisanym kursorem. Wielu odbiorców może
czytać niezależnie. Powtórki rozpoznawaj po `seq`. Pusta tablica po
upływie czasu oczekiwania nie potwierdza wykonania pracy.

| Stan | Znaczenie |
|---|---|
| `awaiting_prompt` | Zarejestrowano sesję, brak jeszcze promptu |
| `superseded` | Kolejny prompt zastąpił niezakończony poprzedni |
| `cancelling`, `cancelled` | Zlecono anulowanie lub potwierdzono koniec próby |
| `queued`, `launching`, `running` | Kolejka, trwała rezerwacja próby lub praca w toku |
| `coordinator_finished` | Koordynator kolejki zakończył turę lub hook sesji interaktywnej zgłosił odpowiedź przy otwartym CLI. |
| `awaiting_coordinator` | Brak jednoznacznego końca, np. zespół nadal pracuje albo odpowiedź była pusta |
| `idle` | Brak świeżych sygnałów interaktywnej pracy przez 300 s, próg ustawia `service run --idle-seconds N`. Możliwa jest dalsza praca. |
| `needs_decision` | Potrzebna decyzja człowieka. Natywny dialog CLI w źródłowym czacie albo pytanie agenta w zleceniu kolejki, które kończy próbę bez odpowiedzi. |
| `done` | Wszyscy agenci zlecenia kolejki zwrócili wynik |
| `failed`, `limit`, `interrupted`, `denied`, `uncertain` | Błąd, zgłoszony limit, przerwanie, odmowa polityki albo brak pewności co do skutków |

Koniec tury podagenta, wyjście procesu i cisza nie kończą zadania
koordynatora. Hook zapisuje metadane także podczas restartu usługi,
niezależnie od dziennika i pamięci projektu. Dostępność sygnałów błędów,
limitów i pytań zależy od CLI. Nie odgadujemy ich z treści odpowiedzi.
Bez hooków lub po nieudanym zapisie może brakować zdarzenia. Koniec wymaga
także potwierdzenia przez serwer zespołu, że nie ma aktywnych podagentów.
Jeśli CLI nie zgłosi limitu, może pozostać tylko sygnał bezczynności.
Gdy host nie podaje ID tury ani promptu, obsługujemy jeden otwarty prompt
naraz. W takim trybie spóźnionego, nieoznaczonego końca z wcześniejszej
tury nie można wiarygodnie odróżnić od bieżącego. Wznowienie nie ponawia
niezakończonych zadań.

#### Osobny adapter MCP przez stdio

Uruchamiaj lokalnie jako `parley service mcp`. Narzędzia `status` z
argumentem `id` i `events` z `id` oraz opcjonalnym `cursor` działają
wyłącznie dla zleceń z polityką `"mcp": "read"` lub `"mcp": "submit"`.
Pominięcie pola oznacza brak dostępu. Dopiero drugi wariant wraz z
`parley service mcp --submit` pozwala użyć `submit` z polami `project`,
`task`, `key`. Adapter nie czyta sesji interaktywnych, odpowiedzi ani
historii innych projektów. Nie ma narzędzia do powłoki, zatwierdzania,
przejmowania sesji ani zdalnego dostępu.

Gniazdo Unix `s` ma prawa `0600`. Obie strony sprawdzają UID. Proces
mogący działać jako ten sam użytkownik ma dostęp do jego plików i CLI.
Ograniczenia MCP dotyczą adaptera. Inny program tego użytkownika może
połączyć się z gniazdem bezpośrednio.
Nie wystawiaj adaptera ani gniazda w sieci. Baza SQLite zawiera
niezaszyfrowane prywatne specyfikacje i wyniki kolejki. Strumień zdarzeń
zawiera tylko ID, stan, czas i numer. Pamięć projektu, lokalny monitor
i historie natywnych CLI zachowują własne zasady prywatności.

#### Instalacja dla użytkownika

`parley service install` zapisuje plik dla bieżącego systemu z bezwzględną
ścieżką do uruchomionej binarki. Wybierz stabilną lokalizację. Program nie
nadpisuje istniejącego pliku. Aktywacja wymaga osobnego polecenia. Na macOS
użyj w sesji graficznej

```bash
launchctl bootstrap "gui/$(id -u)" "$HOME/Library/LaunchAgents/org.parley.runtime.plist"
launchctl print "gui/$(id -u)/org.parley.runtime"
# przed deinstalacją
launchctl bootout "gui/$(id -u)/org.parley.runtime"
```

Na Linuksie plik trafia do `~/.config/systemd/user/parley.service`.

```bash
systemctl --user daemon-reload
systemctl --user enable --now parley.service
systemctl --user status parley.service
# przed deinstalacją
systemctl --user disable --now parley.service
```

Sprawdź też `PATH` widoczny w podglądzie jednostki. Usługa nie ładuje
profilu powłoki ani kluczy API ze środowiska klienta. Przy zmianie ścieżki
binarki odinstaluj starą jednostkę przed przeniesieniem programu.
Deinstalator odmawia usunięcia zmodyfikowanego pliku.

Po wyłączeniu użyj `parley service uninstall` z tej samej binarki i na
Linuksie ponownie `systemctl --user daemon-reload`. Dane kolejki i polityka
pozostają na dysku. Wylogowanie lub wyłączenie komputera może przerwać
procesy. Nie zmieniamy konfiguracji logowania użytkownika.

### Praca w tle, powiadomienia i zadania cykliczne

```bash
parley notify on                      # również off i status
parley codex --background
parley resume ID --background
parley ps
parley attach ID
parley detach ID
parley stop ID
```

Tryb w tle używa GNU Screen. Odłącz się przez Ctrl+A, potem D albo wydaj
`detach` w drugim terminalu. Uruchom monitor ręcznie przez `parley monitor ID`.
`stop` zamyka ekran i przerywa pracę. Zwykła sesja na pierwszym planie
pozostaje związana z terminalem. Powiadomienia są opcjonalne, korzystają
z `osascript` na macOS lub `notify-send` na Linuksie i zależą od ustawień systemu.

```bash
parley schedule add 4h codex MODEL EFFORT "Przejrzyj zmiany w dokumentacji"
parley schedule list
parley schedule start                 # w tle przez GNU Screen
parley schedule result ID_ZADANIA
parley schedule remove ID_ZADANIA
parley schedule stop
```

Wstaw identyfikator modelu i poziom effortu z `parley models --json`.
Pomiń poziom tylko dla modelu bez obsługi effortu. Starsze niepełne zadania
zwrócą `failed` z listą opcji przed uruchomieniem CLI. Usuń taki wpis
i dodaj go ponownie z pełnym wyborem. Możesz też uruchomić
`parley schedule run` na pierwszym planie. Jeden proces w katalogu wykonuje
zadania kolejno. Dodatnie interwały w minutach, godzinach lub dniach liczone są od dodania i od końca
poprzedniej próby. Zadanie uruchamia jeden wbudowany CLI w trybie odczytu
bez limitu czasu wykonania. Wymaga działającego komputera, może zużywać
płatne tokeny i przesyłać dane dostawcy. Ograniczenia narzędzi zależą od CLI.
Baza harmonogramu zawiera treść zadania i ostatni wynik także przy wyłączonej
pamięci. Usunięcie wpisu nie zatrzymuje już rozpoczętej tury.

## Pierwsze zadanie

Po `./build.sh` uruchom koordynatora w katalogu projektu.
W innym repozytorium użyj pełnej ścieżki do binarki.

```bash
./dist/parley codex
./dist/parley monitor       # ręcznie w drugim panelu, jeśli potrzeba
```

W czacie możesz dodawać agentów w dowolnym momencie. Przykład pierwszej wiadomości

> Dodaj w Parley trzech agentów. Ada to architektka API na Codexie z effort high,
> Jan zajmuje się logiką na Claude Opus 5.6 z effort medium, a Ola dokumentacją
> na Antigravity Neon z effort high. Na razie bez zadań.

Monitor pokaże role oczekujące na zadania. Następna wiadomość może brzmieć tak

> Zleć Adzie sprawdzenie interfejsu w src/cli.rs, a Janowi przejrzenie logiki
> w src/team.rs. Dodaj równolegle Pi do oceny czytelności README.md.
> Zbierz wnioski w jednej odpowiedzi.

Można też od razu podać role i zadania w jednej wiadomości. W trybie
`parley codex` Parley wyłącza wbudowaną delegację Codexa na czas sesji,
żeby podagenci trafiali do drzewa przez MCP. W monitorze widać tylko role
utworzone przez Parley.

### Niezależne badania, planowanie i konsultacje

> Przygotuj trzech niezależnych badaczy na Claude Opus, Codex i Antigravity Neon.
> Na razie tylko utwórz zespół.

> Zbadajcie niezależnie ten sam temat. Po zebraniu wszystkich odpowiedzi
> wymieńcie raporty, porównajcie wnioski i zaproponujcie kierunek.

Koordynator wybiera narzędzie. Przy tworzeniu całego składu przez `set_team`
Parley sprawdza listę zastępowanych agentów, dostępność programów i nowe profile.
Zajęty agent, przerwane zadanie lub błędny profil blokują wymianę.
Po udanej zmianie wszyscy czekają na zadanie z pustą sesją, także przy powtórzeniu
imienia. Historia projektu i sumy tokenów pozostają.

Przed wyborem koordynator wywołuje `models` i korzysta z bieżącego katalogu.
Twój wybór oraz ograniczenia kosztu i prywatności mają pierwszeństwo.
Kolejność katalogu nie oznacza rankingu. Koordynator dobiera model do zadania
i nie zakłada, że znajoma nazwa oznacza najlepszy lub najnowszy model.
Jeżeli nie zna modelu, mówi o tym i w razie potrzeby zleca sprawdzenie dokumentacji
dostawcy. Nie powinien z przyzwyczajenia powtarzać poprzedniego wyboru.
Koordynator podaje wybrane modele i poziomy effortu z krótkim uzasadnieniem.

| Zadanie | Model danego CLI | Effort, jeśli dostępny |
|---|---|---|
| Architektura, implementacja, debugowanie, przegląd lub audyt | Najmocniejszy odpowiedni | `high`, wyżej tylko przy wyjątkowej trudności |
| Zwykłe, dobrze określone zadanie | Średni | `medium` |
| Proste, mechaniczne lub masowe zadanie | Szybki | `low` |

W niezależnym panelu koordynator dobiera modele porównywalnej klasy i ten sam
poziom effortu. W `spawn` z tablicą `agents` i w `set_team` każda rola wymaga
`backend`, `model` i `effort`. Przy zmianie CLI przez `update` podaj nowy model
i effort. Pomiń `effort`, gdy katalog potwierdza brak obsługi tego ustawienia
lub adapter zgłasza `effort_optional: true`. Wtedy monitor pokazuje „brak”.
Dla Claude Parley odczytuje poziomy z metadanych każdego modelu. Sam
identyfikator w starszym katalogu nie zwalnia z podania effortu.
Błąd zatrzymuje całe wywołanie
przed utworzeniem agentów. Komunikat podaje rolę, brakujące pola i dostępne
modele z poziomami. Możesz jawnie wskazać model spoza nieaktualnego katalogu.

Przy zmianie samego modelu AGY przez `update` Parley odczytuje poziom
z rozpoznanej końcówki identyfikatora wariantu. Sprzeczny jawny effort powoduje błąd.
Przy wznowieniu starszego zapisu, wczytywaniu szablonu i delegacji pierwszeństwo
ma poziom zapisany w nazwie modelu AGY. Przy wczytywaniu i zapisie szablonów
Parley pomija stary effort, gdy katalog potwierdza brak jego obsługi.
Przy zmianie modelu lub effortu przez `update` wybór musi być kompletny.
W tym samym CLI możesz podać tylko jedno pole, jeśli drugie jest zapisane,
zgłoszone przez CLI lub zbędne. Przechodząc z modelu bez obsługi effortu
na taki, który go wymaga, podaj oba pola razem. Bez zmiany tych ustawień
starsza rozmowa natywna może być kontynuowana jak dotychczas.

Podagenci dziedziczą model i effort rodzica. Jeśli agent z `delegate: true`
ma natywną rozmowę, ale zapis i CLI nie podają ustawień wymaganych dla dzieci,
`send` (także z `resume_pending`) i `round` proszą o uzupełnienie profilu
przez `update` przed uruchomieniem tury. Nowy szablon zapisuje wybór dla
każdej roli. Jeśli w starej sesji brakuje tych danych, Parley używa wartości
zgłoszonych przez CLI albo prosi o uzupełnienie profilu przed zapisem szablonu.

Starszy szablon lub zapis bez natywnej rozmowy CLI może zawierać niepełne
role. Parley oznaczy je „wymaga wyboru modelu” (`choice_required: true`).
`send` i `round` pokażą dostępne opcje bez uruchamiania pracy. Uzupełnij
brakujące pola przez `update`. Dawny skrót modelu można odtworzyć tylko
przy jednoznacznym dopasowaniu do katalogu. Istniejąca rozmowa natywna
zachowuje swój model. Monitor korzysta z danych zgłoszonych przez CLI.

Poziomy z katalogu konkretnego modelu mają pierwszeństwo przed ogólną
listą danego CLI. Gdy katalog nie zna nowego poziomu, Parley przekazuje
jawny wybór do CLI. To CLI sprawdza jego obsługę.

Pole `shared_role` nadaje uczestnikom wspólną rolę, jeśli nie mają własnej.
Każdy zachowuje swoją sesję między rundami i dziedziczy uprawnienia jak
pozostali agenci. Parley pomija automatyczne podpowiedzi z pamięci i informacje
o innych zespołach w wiadomościach do uczestników. Możesz wysłać zadanie
jednej osobie lub dołączyć przez `spawn` specjalistów spoza panelu.

Runda `independent` wysyła wszystkim uczestnikom wspólny brief.
Gdy panel skończy pracę, `consult` udostępnia uczestnikom tylko pomyślne raporty
z ostatniej rundy. Dane mogą trafić do innych dostawców. Późniejsze zadania
indywidualne nie zastępują raportów. Jeśli starszy zapis nie zawiera osobnych
raportów, przed konsultacją przeprowadź nową rundę `independent`.
Po konsultacji można zlecić szczegółowe badanie tym samym składem i ponownie
porównać wyniki. Monitor pokazuje fazę w szczegółach agenta. Samo przygotowanie
składu nie uruchamia żadnej rundy. Zanim koordynator obieca badania w sieci,
sprawdza pole `web_search` w wyniku `models` dla wybranych CLI. Podagenci
Claude i Pi mają ograniczony zestaw narzędzi bez wyszukiwania w sieci.

### Wznowienie całego zespołu

W tym samym katalogu projektu możesz wrócić do ostatniej zapisanej rozmowy
lub wybrać konkretny zespół po krótkim ID Parley albo pełnym ID rozmowy CLI.
Wznowienie zachowuje krótkie ID zespołu.

```bash
./dist/parley sessions          # zapisane zespoły z tego katalogu
./dist/parley resume            # ostatnio zapisany zespół
./dist/parley resume <id>       # wybrany wątek koordynatora i jego zespół
```

Zapis zespołu powstaje przy zmianie stanu przez MCP. Parley zapamiętuje CLI
koordynatora i identyfikator jego rozmowy. `parley resume` wybiera właściwe CLI.
Prywatną rozmowę wznawia w trybie prywatnym. Parley blokuje natywne opcje
wznawiania koordynatora Pi, w tym `--session`, `--session-id` i `--fork`.
Samo otwarcie tego samego katalogu nie podłącza cudzej sesji. Zapis może
otworzyć tylko jeden proces na raz. Wcześniejsze polecenia `parley team codex`,
`parley team resume` i `parley team sessions` nadal działają jako aliasy.

Wrócą profile, drzewo, uprawnienia, limity, ostatnie wyniki, kolejki i odniesienia
do rozmów każdego agenta. Zaraz po wznowieniu można otworzyć monitor.
Zadania przerwane w trakcie pracy pozostają wstrzymane. Poproś koordynatora
o wznowienie wybranego zadania (`send` z `resume_pending: true`) albo odrzucenie
kolejki (`stop`). Ponawiana tura może powtórzyć część operacji. Wznowiony zespół może edytować
pliki, także zapisany przez starszą wersję, chyba że wcześniej cofnięto mu zapis
(patrz Uprawnienia).
Jeśli w starszym zapisie pozostał tylko profil oczekiwanego podagenta,
rodzic otrzyma informację o braku wyniku. Parley nie ponowi utraconego zadania.
Jeśli zadanie jest zapisane, a wyłączenie `persistent` dopiero zaplanowane,
rodzic nadal czeka na wstrzymanego podagenta. Parley zastosuje tę zmianę
po zakończeniu lub zatrzymaniu jego tury.

Stan Parley trafia do prywatnego katalogu `~/.local/state/parley/teams/`.
Pliki mogą zawierać wyniki, fragmenty zadań, treść kolejki i dołączone zmiany.
Pełne rozmowy wbudowanych agentów przechowują odpowiednie CLI. Do wznowienia
potrzebujesz zachowanych sesji tych CLI i rozmowy koordynatora.
Starsze zespoły bez takiego zapisu można odtworzyć z szablonu tylko jako role.

### Praca w zespole

Wystarczy opisać w czacie, kto z kim ma współpracować. Przykład

> Dodaj architekta na Codexie i pozwól mu delegować zadania. Dodaj pod nim
> Olę na Pi i Jana na Claude. Pozwól Oli i Janowi wysyłać sobie wiadomości.
> Na razie cały zespół tylko czyta. Zapisz role jako szablon „api”.

> Ustaw limit dwóch procesów. Zleć architektowi analizę zależności,
> a Oli i Janowi porównanie ich propozycji. Później przywróć zapis
> zespołowi. Zostaw Oli tylko odczyt, a Janowi zleć poprawienie dokumentacji.

Każdy zespół ma osobny proces MCP i własny stan do wznowienia. Praca z kilku terminali w tym
samym katalogu nie łączy zespołów. Wszystkie role pracują jednak w tym samym
katalogu roboczym. Przy równoległej edycji rozdziel pliki między agentów.

| Narzędzie MCP | Zastosowanie |
|---|---|
| `set_team` | Ustawia pełny skład `agents`. Podaj dokładne nazwy dotychczasowych agentów w `replace` lub pustą tablicę dla nowego zespołu. Opcjonalne `shared_role` włącza rundy. |
| `round` | Wysyła wspólny `brief` w fazie `phase` o wartości `independent` lub `consult`. |
| `spawn` | Dodaje tablicę `agents` albo ładuje `template`. Bez `task` rola czeka, z zadaniem trafia do kolejki. |
| `send` | Wysyła `message` do agenta o danym `name`. Zajęty agent otrzyma ją po bieżącej turze. Po odczytaniu pytania przez `wait` jest odpowiedzią. |
| `list` | Pokazuje drzewo powiązań, stan, kolejki, ustawienia i dostępne szablony. |
| `wait` | Zwraca ostatni wynik lub pytanie agenta (`question: true`), a po 25 s bieżący stan. Agent pracuje dalej. Ponów dla `running`, `waiting` i `queued`. |
| `update` | Zmienia parametry wybranej roli, limity zespołu albo zapisuje szablon. |
| `stop` | Przerywa pracę i czyści kolejkę. `recursive` obejmuje potomków. `name: "all"` zatrzymuje cały zespół. |
| `remove` | Zatrzymuje i usuwa rolę z pamięcią. Przy usuwaniu gałęzi podaj `recursive: true`. |
| `models` | Zwraca katalog CLI i modeli oraz ostatnie odczyty limitów dostawców z wiekiem danych. |

Podagent Codex musi potwierdzić zakończenie tury przez `turn.completed`.
Brak potwierdzenia lub zatrzymanie przez limit daje status `failed`.
`wait` zwraca przyczynę i dostępną część odpowiedzi, a przy limicie także
`limit: true`.

Serwer MCP kończy pracę agentów po `SIGINT`, `SIGTERM` lub `SIGHUP`.
Po wyjściu CLI Parley kończy pozostałe procesy w osobnej grupie agenta.

Parley nie ma domyślnego CLI. Gdy zostawiasz wybór koordynatorowi, dobiera
on CLI, model i effort osobno dla każdej roli, z uwzględnieniem Twoich
ograniczeń.
Wbudowane opcje to `agy`, `claude`, `codex` i `pi` (lokalne LM Studio).
Model wybrany w ustawieniach Pi dla dostawcy `lmstudio` jest widoczny
w `models` jako `configured_model`. Tworząc rolę przez `spawn` lub `set_team`,
koordynator nadal musi podać model jawnie. Gdy lokalny serwer z `baseUrl` dostawcy `lmstudio`
w `models.json` Pi jest wyłączony lub nie udostępnia modelu znanego Pi ani
wskazanego dla agenta, Parley odmawia tworzenia agentów Pi, a `models`
pokazuje `available: false`. Po włączeniu LM Studio Pi wraca bez restartu
zespołu. Istniejący agenci pozostają w składzie. Lokalną próbę uruchomisz
przez `./dist/parley demo [MODEL [EFFORT]]`. Demo używa podanego modelu albo
ustawienia `defaultModel` użytkownika dla `lmstudio`. Jeśli brakuje obu,
prosi o podanie modelu. Bez argumentu effort demo pozostawia to ustawienie Pi.
Treść zadania i odczytanych plików może trafić do dostawcy wybranego CLI.
Koordynator otrzymuje także wyniki Pi. Opcja `include_diff: true` w `spawn`
lub `send` dołącza do zadania cały wynik `git diff HEAD` bez plików
nieśledzonych. Jeśli zawiera też zmiany spoza przeglądu, koordynator
wskazuje recenzentowi właściwe pliki zamiast dołączać całość bez zgody.

### Uprawnienia i pytania do użytkownika

Zespół uruchomiony przez `parley codex`, `parley claude`, `parley pi`, menu
lub `parley resume` może od razu edytować pliki projektu. Nie potrzebujesz
flag, a Parley nie pokazuje formularzy zgody. Agent dziedziczy dostęp rodzica
(`permissions: "inherit"`).

- `permissions: "read-only"` ogranicza rolę i wszystkich jej potomków.
  Obowiązuje od następnego uruchomienia procesu, także przy podsumowaniu
  odpowiedzi dzieci i wznawianiu wstrzymanego zadania.
  Dotyczy to też profili zapisanych w starszych sesjach. Aby ponownie
  dziedziczyć dostęp, ustaw dla danej roli `permissions: "inherit"`.
- `permissions: "workspace-write"` nie rozszerza dostępu ponad to, co ma
  rodzic i zespół. Dawna wartość `ask` z zapisanych sesji i szablonów znaczy
  teraz to samo.
- Własne CLI bez `write_args` pracuje tylko do odczytu.

Zapis całego zespołu wyłączysz w czacie. Koordynator wywołuje wtedy `update`
z samym `team_permissions: "read-only"`, a `"workspace-write"` przywraca
zapis. Zmiana działa od razu dla kolejnych uruchomień. Już działający proces
zachowuje swój dostęp do końca tury, aby przerwać go od razu, użyj `stop`.
Zapis przywrócisz, gdy w kolejkach nie ma pracy. Cofnięcie jest zapisywane
z zespołem i obowiązuje po `parley resume`, dopóki nie przywrócisz zapisu.

Jeśli uruchomisz koordynatora tylko do odczytu, zespół też będzie tylko czytać
i w tej sesji nie można tego zmienić.

```sh
parley codex --sandbox read-only
parley claude --permission-mode plan
```

To ograniczenie nie jest zapisywane, więc zwykłe `parley resume` przywraca zapis.
Parley sprawdza tylko te opcje startowe. Nie widzi trybu z pliku konfiguracji
CLI ani zmian wprowadzonych w trakcie rozmowy. Dawna flaga `--team-write` jest nadal
przyjmowana. Ma znaczenie tylko razem z powyższymi opcjami, zostawia wtedy
zespołowi zapis.

Domyślny zapis nie dotyczy `parley service`, `parley schedule` ani `parley demo`.
Agenci w tych trybach tylko czytają. `parley codex --background` to zwykła sesja
interaktywna z domyślnym zapisem.

Dziedziczenie dotyczy edycji plików projektu. Poszczególne CLI stosują
własne mechanizmy i różne zestawy narzędzi. Prawo edycji nie przenosi
dostępu do powłoki, sieci ani serwerów MCP. Nie gwarantuje też izolacji
systemu plików.

Agent może przerwać pracę i zwrócić pytanie tak/nie. Koordynator dostaje je
w wyniku `wait` z polem `question: true`, zadaje Ci je w czacie i przekazuje
odpowiedź agentowi przez `send`. Do tego czasu kolejka tego agenta czeka, także
po wznowieniu sesji. Odpowiedzią jest pierwsza wiadomość koordynatora wysłana
po odczytaniu pytania przez `wait` i to ona trafia na początek kolejki.
Wcześniejsza wiadomość trafia na koniec, pytanie pozostaje otwarte, a wynik
`send` informuje o tym w polu `note`. `stop` odrzuca pytanie
razem z kolejką. Pytanie nie zajmuje miejsca w limicie procesów i nie blokuje
innych agentów. Rodzic dostaje polecenie, by nie odpowiadać na pytanie potomka,
tylko zadać je jako własne. Zamyka to tylko pytania, które rodzic dostał
w raportach.

Parley nie przechwytuje natywnych dialogów CLI o logowanie, dostęp do systemu
czy konkretne wywołanie narzędzia. Nie podawaj haseł ani tokenów w odpowiedziach
dla agentów.

### Pamięć, delegowanie i ustawienia

- Domyślne `persistent: true` oznacza jedną natywną rozmowę na agenta.
  Kolejny proces CLI wznawia ją po dokładnym ID przez `codex exec resume`,
  `claude --resume`, `pi --session` lub `agy --conversation`. Kontekst i jego
  kompresję obsługuje CLI. Własne adaptery tekstowe dostają zapis wcześniejszych
  zadań i zwróconych odpowiedzi, bo nie udostępniają protokołu sesji.
- `clear_memory: true` zachowuje wynik trwającej tury. Następny proces zaczyna
  nową rozmowę, również po wznowieniu zespołu lub przy `restart: true`.
  Zmiana CLI też rozpoczyna nową rozmowę. Stare pliki historii CLI pozostają.
- `persistent: false` wyłącza kontynuację i zachowuje w zapisie Parley tylko
  profil danej roli. Przed zmianą `persistent` u oczekującego rodzica lub
  dziecka, na które czeka, zakończ albo zatrzymaj delegację.
- Zmiana modelu lub effortu działa od następnego procesu. `restart: true`
  przerywa proces i ponawia zadanie natychmiast z bieżącymi uprawnieniami
  profilu. Ograniczenia nadawcy nadal obowiązują. Już wykonane operacje
  nie są cofane i mogą się powtórzyć.
- `parent` wskazuje nadrzędną rolę. `delegate: true` pozwala tworzyć
  potomków z tym samym CLI, modelem, effortem i zakresem uprawnień. Rodzic zwalnia
  miejsce, czeka na wyniki i dostaje je wspólnie do podsumowania.
  `peers` to lista dozwolonych odbiorców w tej sesji. Dla rozmowy w obu
  kierunkach ustaw obie listy. Agent bez edycji nie może wysłać wiadomości
  do agenta z edycją. Wiadomość lub zadanie od agenta bez edycji zawsze
  wykonuje się tylko do odczytu, także gdy odbiorca dostał zapis później.
  Ograniczenie tury do odczytu obejmuje jej podsumowanie, wznowienie
  i odpowiedź na pytanie. Przy starszym pytaniu bez informacji o uprawnieniach
  odpowiedź również ma tylko odczyt. Nowe zadanie korzysta z bieżącego profilu.
  Komunikacja odbywa się między turami.
- Parley nie ustala czasu pracy, budżetu tur, liczby agentów ani długości
  kolejki. Nie obcina zadań, wyników ani dołączanego diffu. Koszty tokenów
  i zużycie zasobów mogą rosnąć do zakończenia pracy lub ręcznego `stop`.
  Procesy wymagają działającego serwera zespołu. Do pracy po odłączeniu
  terminala użyj `--background`. Nadal obowiązują możliwości CLI i dostawcy.
- Opcjonalnie `update` bez nazwy przyjmuje dodatnie `max_parallel`
  i `max_depth`. Wartość `null` usuwa wybrane ustawienie. Przy wczytywaniu
  starszych zapisów wartości 4 procesów i 3 poziomów są traktowane jako
  dawne ustawienia domyślne. Jeśli wybrano je ręcznie, trzeba je ustawić ponownie.
- `update` z samym `save_template` zapisuje profile w
  `~/.config/parley/teams/<nazwa>.json`. Plik zawiera też uprawnienia
  i relacje. Zadania, odpowiedzi i historia pozostają poza szablonem.
  Istniejący plik nie zostanie nadpisany. `spawn` z polem `template`
  wczytuje role bez uruchamiania procesów.

### Własne CLI

Opcjonalny plik `~/.config/parley/adapters.json` jest wczytywany przy starcie
sesji. Poniżej przykładowa konfiguracja programu użytkownika.

```json
{
  "local": {
    "command": "/opt/bin/my-reader",
    "args": ["--model", "{model}", "--level", "{effort}"],
    "models": ["small", "large"],
    "efforts": ["low", "high"]
  }
}
```

Program dostaje polecenie na stdin i zwraca tekst na stdout. Parametry
`PARLEY_MODEL` i `PARLEY_EFFORT` są też dostępne w środowisku. Argumenty są
przekazywane bez powłoki. Opcjonalne `write_args` zastępują `args` dla edycji.
Jeżeli lista `efforts` jest pusta lub pominięta, a w `args` i `write_args`
nie występuje `{effort}`, podanie effortu jest opcjonalne.
Używaj zaufanego programu, który sam egzekwuje uprawnienia. Monitor widzi
start i koniec takiego procesu. Szczegółowe zdarzenia pochodzą z wbudowanych CLI.

Agent może zamiast zwykłej odpowiedzi zwrócić jeden obiekt JSON.
Pytanie ma postać `{"parley":1,"confirm":"Czy zastosować wariant A?"}`.
Wiadomość to np. `{"parley":1,"send":[{"to":"jan","message":"Porównaj API"}],"answer":"Wysłano"}`.
Delegowanie ma postać `{"parley":1,"spawn":[{"name":"tests","role":"Tester","task":"Sprawdź testy"}]}`.
Parley weryfikuje relacje i limity przed przekazaniem pracy.

### Dziennik agentów

Serwer Parley automatycznie zapisuje zdarzenia zespołu w osobnym pliku JSONL.
Działa też z `--no-monitor`. Wznowienie przez `parley resume` dopisuje kolejne
zdarzenia do tego samego pliku. ID w poniższych przykładach to krótkie ID
Parley widoczne w monitorze i w `parley sessions`.

```bash
parley logs                              # ostatnio aktualizowany log tego projektu
parley logs 5b3e8b01f62a                  # pełna historia jednej sesji
parley logs 5b3e8b01f62a --agent review   # tylko agent review
parley logs 5b3e8b01f62a --json           # po jednym obiekcie JSON na zdarzenie
parley logs 5b3e8b01f62a --path           # ścieżka do pliku
tail -f "$(parley logs 5b3e8b01f62a --path)"
```

Dziennik rozróżnia utworzenie i odtworzenie agenta, pytania agentów,
wysłanie wiadomości, zatrzymanie i usunięcie. `update_scheduled` oznacza
planowaną zmianę profilu, a `agent_updated` jej zastosowanie. Pole `changes`
zawiera poprzednią i nową wartość. `model` i `effort` opisują profil.
`reported_model` i `reported_effort` pojawiają się, jeśli CLI podało te dane.
`coordinator_session_id` oraz `agent_session_id` identyfikują powiązane rozmowy,
gdy są dostępne. `ts_ms` to czas Unix w milisekundach. Do porównania tur służą
zdarzenia `turn_finished` z czasem, statusem, liczbą narzędzi, kodem wyjścia
i zużyciem tokenów, jeśli CLI je zwróciło. Przykład analizy z `jq`

```bash
parley logs --json | jq -r 'select(.event=="turn_finished") |
  [.agent, .backend, (.reported_model // .model), .status, .duration_ms, .usage.total] | @tsv'
```

Pliki pozostają w `~/.local/state/parley/logs/<klucz-projektu>/<id>.jsonl`
(katalogi `0700`, plik `0600`) do ręcznego usunięcia. Zawierają nazwy, opisy ról
i identyfikatory sesji. Zanim udostępnisz log, sprawdź te pola. Do dziennika
nie trafiają treści zadań, wiadomości, pytań, odpowiedzi, diffy, argumenty
narzędzi ani teksty błędów. `PARLEY_LOG=0 parley codex` wyłącza zapis dziennika
dla tego uruchomienia. Zapis stanu do wznawiania i historia CLI działają osobno.

### Monitor

Od wersji 0.16.0 ręcznie uruchomiony `parley monitor` pokazuje aktywne sesje
i kolejkę użytkownika we wszystkich projektach i worktree. Możesz go otworzyć
z dowolnego katalogu, także przy wyłączonej usłudze.

```bash
parley monitor
parley monitor --once                       # aktywne sesje i kolejka
parley monitor --history                    # pełna zachowana historia
parley monitor --history --once             # całość bez limitu 100
parley monitor --history --project demo     # fragment nazwy lub początek klucza (min. 8 znaków)
parley monitor --help
```

Przekierowanie wejścia lub wyjścia działa jak `--once`. Czas jest lokalny.
Przy powtarzających się nazwach katalogów listę uzupełnia skrót klucza projektu.
Każdy wiersz odpowiada parze klucz projektu i ID Parley. Wznowienia oraz
kolejne tury tego samego zespołu znajdziesz razem. W historii `--once`
wiersze wcięte pod sesją zawierają też ID, stan i czas poszczególnych zadań
interaktywnych. Najnowsze zmiany są na górze.

| Klawisz | Monitor globalny |
|---|---|
| h lub Tab | Przełącz aktywne sesje i pełną historię. |
| ↑/↓ lub k/j | Wybierz sesję albo agenta. W szczegółach przewijaj po jednej linii. |
| PgUp/PgDn, g/G | Przejdź o stronę, na początek lub koniec. Pod agentami są metadane sesji. |
| / | Wróć do listy i filtruj po projekcie, kluczu, ID sesji lub zadania i stanie. Enter zatwierdza, c poza edycją czyści filtr. |
| Enter | Otwórz sesję. Ustaw ▸ przy agencie, koordynatorze lub usłudze i naciśnij Enter ponownie. |
| Esc | Wróć o poziom. Na liście pozostaje filtr sesji. |
| r | Odśwież teraz. Monitor sam odświeża dane co 2 s. |
| q | Zamknij monitor. Praca zespołu trwa dalej. |

#### Co zużywa tokeny w wersji 0.17.0

Uruchom `parley monitor`, wybierz sesję i naciśnij Enter. Przy agentach
widać stan, łączne tokeny, przyrost Δ60s, liczbę narzędzi i ostatnią czynność,
jeżeli CLI je zgłosiło. **Możliwa pętla** oznacza co najmniej cztery kolejne
wywołania tego samego narzędzia z identycznymi argumentami w ciągu 60 s,
w jednej turze. Porównanie korzysta z pełnych argumentów przed skróceniem
i maskowaniem. Zmiana np. ścieżki lub zakresu odczytu przerywa serię.
Początek, aktualizacje i wynik o tym samym ID liczą się raz. Odświeżanie
nie dodaje operacji. Po zakończeniu widać ostatnią serię, dopóki działa
serwer zespołu. Zwykłe odpytywanie też może wywołać ostrzeżenie.
Monitor nigdy sam nie zatrzymuje agenta.

Drugi Enter pokazuje zadanie, publiczną odpowiedź lub pytanie, błąd,
czas pracy procesów i tury, czas od aktywności, narzędzia oraz kod wyjścia.
Niżej znajdziesz operacje od najnowszej, z czasem odbioru, m.in. plikami,
wzorcami, poleceniami i dostępnymi wynikami tekstowymi. Na przykład
po czterech wywołaniach `cargo test` sprawdź, czy kolejny wynik się zmienia.
Wybór jest związany z projektem i ID sesji, a na żywo także z procesem
i instancją agenta. Gdy źródło znika lub zmienia tożsamość, wybierz agenta
ponownie. Zakończonej sesji szukaj pod `h`.

Tokeny są podane dla tury i łącznie. Input zawiera odczyty z cache.
Δ 60 s to przyrost zgłoszony w bieżącym i 11 poprzednich przedziałach
po 5 s, do teraz lub do ostatniej aktywności w zapisie. Na żywo obejmuje
również poprzednie tury agenta w tym procesie serwera. Migawka zapisana
do wznowienia zachowuje próbki tylko ostatniej tury.
Gdy dostępny jest tylko dziennik, okno obejmuje raporty zakończonych tur
według czasu ich zakończenia. CLI może podać całą sumę dopiero po turze.
Kreska oznacza brak pomiaru lub korektę w dół. Liczniki nie określają ceny.

**Zakres danych**

- Na żywo serwer trzyma w RAM do 48 operacji bieżącej lub ostatniej tury.
  Pokazuje wybrane pola publicznych zdarzeń Codexa, Claude Code, Pi i AGY.
  Tekst pola jest ograniczony do 4096 bajtów. Wynik bez pasującego ID może
  pojawić się osobno. Adapter tekstowy nie dostarcza operacji.
- Starsza migawka lub zapis zespołu zawiera do 24 skrótów czynności i do
  1200 znaków zadania. Agent nietrwały może zostawić tylko profil i liczniki.
  Dziennik pozwala pokazać do 48 ostatnich zdarzeń agenta. Pełnych poleceń
  i wyników narzędzi nie da się z niego odzyskać. „W toku” w zapisie
  historycznym nie potwierdza życia procesu.
- Koordynator interaktywny udostępnia ostatni sygnał hooka, np. narzędzie
  i plik, oraz zapisane pytania i odpowiedzi, jeżeli są dostępne. Włączona
  pamięć tego projektu może uzupełnić widok o maksymalnie 12 tur danej roli.
  Parley tworzy nową bazę `memory.sqlite` z prawami `0600` także przy
  `umask 022`. Monitor pomija bazę, jeśli ona lub jej pliki pomocnicze
  dają dostęp grupie lub innym użytkownikom. Nie zmienia praw starszych plików.
  Monitor pomija powiązane projekty. Sesja `--private` pomija hooki i pamięć.
- W kolejce wybierz wykonawcę, aby zobaczyć zadanie i zachowany wynik.
  Dla koordynatora Codex w usłudze dostępne są również operacje w trakcie
  pracy. Wiersz Usługa pokazuje do 100 zmian stanu z czasem i ID zadania.
  Usługa nie zachowuje pełnego przebiegu wywołań.

Znak ● oznacza aktywną sesję, ◷ pozycję kolejki, a · wpis historyczny.
Pod agentami widać źródło, CLI, czas rozpoczęcia i zmiany, stan sesji
oraz ostatni zapis zadania. Brak podagentów, koniec konsultacji i stan
`coordinator_finished` pojedynczej tury interaktywnej nie zamykają CLI.
Monitor weryfikuje procesy po UID, PID i czasie startu. Po restarcie demona
wykonawcę kolejki może nadal potwierdzać zajęta blokada jedynej próby.
Sam zapis `running` po awarii nie potwierdza życia. Bez potwierdzenia sesja
pozostaje w historii, a niepewny wynik trzeba sprawdzić w źródłowym projekcie.

Globalny monitor czyta prywatne migawki Parley z `/tmp/parley-team-<uid>-<klucz>`
i bazę `~/.local/state/parley/service/state.sqlite`. Do historii dołącza
dzienniki `logs/<klucz>/*.jsonl` i zapisy `teams/*.json` ze stanu Parley.
Nie przeszukuje katalogów domowych ani repozytoriów. Zmienna
`PARLEY_MONITOR_DIRS` ogranicza wykrywanie migawek w `/tmp` do podanych
bezwzględnych katalogów projektów oddzielonych dwukropkiem. Przydaje się
w testach z osobnym `HOME`. Nie ogranicza odczytu historii z tego `HOME`.

W globalnym widoku widać nazwę katalogu lub alias projektu usługi i klucz.
Dawny dziennik może mieć tylko klucz. Dla zapisu bez krótkiego ID i bez
powiązanego dziennika monitor pokazuje zastępcze ID `legacy-…`.
Globalna lista, filtr, `--once` i przekierowane wyjście pomijają dane
poszczególnych agentów. Treść szczegółów otwiera się tylko po wyborze
w tym samym terminalu właściciela. Dotyczy to także lokalnego zapisu
`--private`. Uważaj przy udostępnianiu ekranu. Monitor usuwa sterowanie
terminalem i maskuje typowe klucze, tokeny i hasła. Maskowanie jest
heurystyczne i może pominąć sekret albo zasłonić część zwykłego tekstu.

Pełniejsze dane na żywo wymagają tej samej binarki Parley po obu stronach
lokalnego gniazda Unix w prywatnym katalogu monitora. Przy braku dostępu
pozostaje migawka. Nowa treść operacji nie trafia do plików stanu, dziennika,
MCP ani kontekstu innych agentów. Monitor nie włącza logów ani pamięci,
nie importuje historii CLI i nie odczytuje bloków rozumowania. Ograniczenia
interfejsu nie izolują systemowo innych procesów tego samego użytkownika.
Uszkodzone lub niedostępne źródło może pozostawić lukę. Sesji bez zachowanego
zapisu nie da się odtworzyć po zakończeniu.

#### Lokalny monitor zespołu

Monitor automatyczny w Rex i Herdr czeka tylko na ID swojego koordynatora.
`--local` otwiera jedyną aktywną sesję z bieżącego katalogu albo pozwala
wybrać ją strzałkami i Enterem. Wybrany zespół pozostaje przypięty.
Ten widok może zawierać prywatne treści.

```bash
parley monitor 5b3e8b01f62a
parley monitor --local
parley monitor --all                    # wszystkie drzewa w tym katalogu
parley monitor --local --once           # dawna lokalna migawka
parley monitor --once 5b3e8b01f62a
```

Każdy korzeń oznacza osobny serwer zespołu w tym katalogu. Monitor jest
tylko do odczytu. Pokazuje nazwę, CLI, model, effort, rolę, czas i ostatnią
czynność zgłoszoną przez CLI. Model i effort zgłoszone przez CLI mają
pierwszeństwo przed ustawieniami roli. Monitor pokazuje „nieustalony”,
gdy wartość jest nieznana, i „brak”, gdy katalog wyklucza ustawianie effortu.
W AGY poziom może wynikać z końcówki identyfikatora wariantu modelu.

Przy wznowieniu istniejącej rozmowy Parley nie zastępuje brakujących ustawień
wyborem z dzisiejszego katalogu. Ostatnie znane wartości zgłoszone przez CLI
pozostają widoczne w monitorze i `list`.
Dla starszych sesji AGY bez zapisanego modelu monitor sprawdza diagnostykę
startu w `~/.gemini/antigravity-cli/log/` według czasu uruchomienia i PID.
Monitor nie zmienia zapisu sesji.

Zakładka historii korzysta z pamięci Parley. Wąskie panele mają układ wielowierszowy.

Na szerokim ekranie drzewo zespołu jest po lewej stronie, a panel wybranego
agenta po prawej. W wąskim terminalu panele układają się jeden pod drugim.
Monitor używa kolorów ANSI z Twojego terminala. `NO_COLOR=1 parley monitor`
zostawia wyłącznie wyróżnienia tekstu. W widoku `--once` pozostaje prosta
tabela, którą można przekierować do pliku.

| Klawisz | Widok zespołu |
|---|---|
| ↑/↓ lub j/k | Wybierz agenta oznaczonego znakiem ▸. |
| m | Przełącz drzewo między aktywnością a modelami i poziomem effort. |
| w | Przełącz wykresy między odstępami 5 s a kolejnymi turami. |
| Enter | Rozwiń panel agenta na cały ekran lub wróć do drzewa. |
| q | Zamknij monitor. Zespół pracuje dalej. |

W obu trybach drzewa kolumny `TOKENY` i `CZAS` pozostają przy nazwie
każdego agenta. Pokazują łączne zużycie od utworzenia roli i sumę czasu
działania jej procesów CLI, w tym trwającą turę. Oczekiwanie w kolejce
nie zwiększa licznika. `Tura` w szczegółach podaje osobno
czas bieżącej albo ostatniej tury. Dla starszych serwerów monitor korzysta
z dziennika sesji. Znak `~` oznacza, że dostępny był tylko czas jednej tury.

Panel agenta pokazuje bieżącą czynność, zadanie i dostęp do edycji.
Pytania i błędy są na górze. Do ostatnich operacji
można wrócić klawiszem 3.

Pod danymi wybranego agenta monitor rysuje trzy wykresy. Od lewej do prawej
widać kolejne przyrosty liczby tokenów, średnią liczbę tokenów wyjściowych
na sekundę i liczbę wywołań narzędzi. Każdy wykres ma własną skalę. Po prawej
są wartości dla całej bieżącej lub ostatniej tury. Na wyższych wykresach
znak ↑ oznacza maksimum widoczne na wykresie. W szerokim drzewie kolumna
`NARZĘDZIA` pokazuje też ostatnie 10 słupków każdego agenta.

W widoku czasu jeden słupek obejmuje 5 s, a okno do 5 minut. Raport trafia
do słupka z chwili odbioru. Tempo to średnia między raportami CLI, od startu
procesu dla pierwszego raportu. Obejmuje również czas oczekiwania na narzędzia.
Przerwa bez raportu pozostaje pusta, a kreska oznacza zmierzone zero.
Klawisz `w` pokazuje osobny słupek dla każdej tury z dziennika sesji
oraz trwającą turę. Znak × oznacza brak pomiaru. W starszych sesjach
bez próbek czasowych monitor od razu pokazuje tury. Przy wyłączonym
dzienniku dostępne są tylko dane ostatniej lub bieżącej tury.

W panelu tokenów ciągły odcinek oznacza wejście, a przerywany wyjście.
Długości pokazują proporcję obu liczników podanych przez CLI. Odczyty
z cache są raportowane osobno. Panel mieści się też w rozwiniętym widoku
na mniejszych ekranach. Nagłówek sumuje raporty podagentów, także usuniętych.
Pomija koordynatora i adaptery tekstowe. Znak `—` oznacza brak raportu.
Liczniki zostają po `parley resume`, również dla ról bez pamięci.

Codex i AGY podają na końcu tury liczniki całej rozmowy. Parley zapisuje
ostatni odczyt i po wznowieniu liczy tylko przyrost. Nowa rozmowa lub spadek
licznika rozpoczyna pomiar od nowa. Jeśli brakuje poprzedniego odczytu,
np. po wczytaniu starego zapisu, pierwszy raport ustala punkt odniesienia.
W tej turze Parley pokazuje tylko dostępne pomiary kroków AGY lub brak danych.
Claude podaje zużycie tury, a Pi raportuje wiadomości. Końcowy raport tury
zastępuje jej częściowe pomiary.

W Codexie odczyty z cache wchodzą w skład wejścia. AGY podaje je osobno,
więc mogą przekraczać liczbę tokenów wejściowych. Liczniki nie określają
ceny ani zajętości kontekstu. Dokładne wartości pokazuje `monitor --local --once`.
W MCP `list` zwraca sumę zespołu w `usage`. Dla każdego agenta `usage` oznacza
sumę od utworzenia roli, a `turn_usage` bieżącą lub ostatnią turę. Te same
pola zawierają wyniki agentów z kolejki usługi i harmonogramu.

Podczas pracy zespół atomowo aktualizuje plik w prywatnym katalogu
`/tmp/parley-team-…` (0700). Zawiera on m.in. skrót zadania, nazwy modeli,
ostatnie 24 zdarzenia, próbki liczników, ścieżki, wzorce wyszukiwania i ewentualny komunikat
błędu. Po normalnym wyjściu proces usuwa plik. Otwarty monitor zachowuje
ostatni widok do pojawienia się nowej sesji. Monitor pomija osierocone
pliki bez ich usuwania. Uruchomienie interaktywnego CLI zostawia też
w tym samym katalogu mały plik `<pid>.host` z metadanymi procesu. Dzięki
niemu monitor rozpoznaje otwarty czat także między połączeniami MCP.

## 📦 Instalacja

Wymagania: **macOS** lub **Linux** oraz wybrane CLI agentów w `PATH`.

```bash
# Homebrew (macOS, Linux)
brew install zbyhoo/parley/parley

# Arch Linux (AUR)
yay -S parley-ai

# Cargo (dowolny system z Rustem)
cargo install --git https://github.com/zbyhoo/parley --bin parley --locked
```

## 🔨 Budowanie i wydawanie

```bash
./build.sh                       # lokalny build release -> dist/parley
./packaging/release.sh --dry-run # podgląd wydania (Homebrew + AUR + GitHub Release)
./packaging/release.sh           # publikacja tagu vX.Y.Z z Cargo.toml
```
