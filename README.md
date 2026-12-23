# Parley

Jeden czat z koordynatorem i drzewo podagentów. Uruchom `parley` w katalogu
projektu. Wybierz numer albo nazwę CLI i zatwierdź Enterem. `q` zamyka menu.
Możesz też od razu uruchomić wybranego koordynatora.

```bash
parley codex
parley claude
parley pi
```

Każdy start tworzy nową sesję z własnym krótkim ID i serwerem MCP. W Rex i Herdr
Parley otwiera po prawej monitor tej sesji, zostawiając fokus w czacie. Dotyczy
to także wyboru z menu i `parley resume`. Automatyczny monitor kończy pracę
razem z koordynatorem. Możesz zamknąć sam monitor klawiszem `q`.

```bash
parley codex --no-monitor
parley claude --no-monitor --model sonnet
parley --no-monitor          # wybór koordynatora bez otwierania panelu
```

W innych terminalach i przy przekierowanym wejściu lub wyjściu Parley
pomija podział. Gdy nie uda się otworzyć panelu, czat nadal się uruchomi.
Opcję `--no-monitor` podaj przed separatorem `--`. Kolejne
argumenty trafiają do CLI, np. `parley claude --model sonnet`. Codex dostaje
konfigurację na czas procesu, Claude Code parametry MCP i ID rozmowy, a Pi
tymczasowe rozszerzenie z `registerMcpServer`. Wymagane są wersje CLI
obsługujące te funkcje. Parley nie zmienia globalnych ustawień ani plików
konfiguracyjnych w projekcie. Antigravity i adaptery tekstowe pełnią rolę
podagentów. Stary tryb osobnych terminali został usunięty.

### Dostępność CLI i modeli

`parley` sprawdza prawo wykonania w `PATH` i odczytuje lokalne katalogi.
Menu nie uruchamia modeli i nie wykonuje zapytań sieciowych. Przy przekierowaniu
wejścia albo wyjścia lista jest wypisywana bez czekania na wybór.

```bash
parley models             # CLI, role i znane identyfikatory
parley models --json      # także źródła, effort i informacja o instalacji
parley models --refresh   # dodatkowo uruchamia agy models z limitem 5 sekund
```

Źródłami są `models_cache.json` Codexa, ostatni dostępny katalog
`cache/model-catalog` Claude Code, ustawienia LM Studio w Pi i `adapters.json`.
Udane odświeżenie zapisuje identyfikatory Antigravity w
`~/.config/parley/agy-models.json`. Katalogi mogą być nieaktualne.
Obecność programu nie potwierdza logowania, dostępu do danego modelu ani
uruchomienia LM Studio. Brak danych nie blokuje podania ID ręcznie.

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
Samo otwarcie tego samego katalogu nie podłącza cudzej sesji. Zapis może
otworzyć tylko jeden proces na raz. Wcześniejsze polecenia `parley team codex`,
`parley team resume` i `parley team sessions` nadal działają jako aliasy.

Wrócą profile, drzewo, uprawnienia, limity, ostatnie wyniki, kolejki i odniesienia
do rozmów każdego agenta. Zaraz po wznowieniu można otworzyć monitor.
Zadania przerwane w trakcie pracy pozostają wstrzymane. Poproś koordynatora
o wznowienie wybranego zadania (`send` z `resume_pending: true`) albo odrzucenie
kolejki (`stop`). Ponawiana tura może powtórzyć część operacji. Poprzednie zgody
nie są przenoszone, a pytania wymagają ponownego potwierdzenia.

Stan Parley trafia do prywatnego katalogu `~/.local/state/parley/teams/`.
Pliki mogą zawierać wyniki, fragmenty zadań, treść kolejki i dołączone zmiany.
Pełne rozmowy wbudowanych agentów przechowują odpowiednie CLI. Do wznowienia
potrzebujesz zachowanych sesji tych CLI i rozmowy koordynatora.
Starsze zespoły bez takiego zapisu można odtworzyć z szablonu tylko jako role.

### Praca w zespole

Wystarczy opisać w czacie, kto z kim ma współpracować. Przykład

> Dodaj architekta na Codexie i pozwól mu delegować zadania. Dodaj pod nim
> Olę na Pi i Jana na Claude. Pozwól Oli i Janowi wysyłać sobie wiadomości.
> Na razie wszyscy tylko czytają. Zapisz role jako szablon „api”.

> Ustaw limit dwóch procesów. Zleć architektowi analizę zależności,
> a Oli i Janowi porównanie ich propozycji. Później ustaw Janowi edycję
> za moją zgodą i zleć mu poprawienie dokumentacji.

Każdy zespół ma osobny proces MCP i pamięć. Praca z kilku terminali w tym
samym katalogu nie łączy zespołów. Wszystkie role pracują jednak w tym samym
katalogu roboczym. Przy równoległej edycji rozdziel pliki między agentów.

| Narzędzie MCP | Zastosowanie |
|---|---|
| `spawn` | Dodaje tablicę `agents` albo ładuje `template`. Bez `task` rola czeka, z zadaniem trafia do kolejki. |
| `send` | Wysyła `message` do agenta o danym `name`. Zajęty agent otrzyma ją po bieżącej turze. |
| `list` | Pokazuje drzewo powiązań, stan, kolejki, ustawienia i dostępne szablony. |
| `wait` | Zwraca ostatni wynik, otwiera pytanie o zgodę lub po 5 s zwraca stan. Ponów dla `running`, `waiting` i `queued`. |
| `update` | Zmienia parametry wybranej roli, limity zespołu albo zapisuje szablon. |
| `stop` | Przerywa pracę i czyści kolejkę. `recursive` obejmuje potomków. |
| `remove` | Zatrzymuje i usuwa rolę z pamięcią. Przy usuwaniu gałęzi podaj `recursive: true`. |
| `models` | Zwraca ten sam lokalny katalog co `parley models --json`. |

Parley nie ma domyślnego CLI. Gdy zostawiasz wybór koordynatorowi, dobiera
on CLI, model i effort osobno dla każdej roli, z uwzględnieniem Twoich
ograniczeń. W wywołaniu `spawn` każda nowa rola wymaga pola `backend`.
Wbudowane opcje to `agy`, `claude`, `codex` i `pi` (lokalne LM Studio).
Pi używa `defaultModel`, jeśli `defaultProvider` to `lmstudio`. W przeciwnym
razie podaj model. Lokalną próbę uruchomisz przez `./dist/parley demo [model]`.
Treść zadania i odczytanych plików może trafić do dostawcy wybranego CLI.
Koordynator otrzymuje także wyniki Pi. Opcja `include_diff: true` w `spawn`
lub `send` dołącza do zadania `git diff HEAD` bez plików nieśledzonych (128 KiB UTF-8).

### Uprawnienia i pytania do użytkownika

- `permissions: "read-only"` jest domyślne. Parley ogranicza narzędzia lub
  sandbox zależnie od CLI. To nie jest pełna izolacja systemu plików.
- `permissions: "ask"` wymaga potwierdzenia przed każdą turą z edycją.
  Zgoda dotyczy całej tury procesu i może obejmować kilka zmian w plikach.
- `permissions: "workspace-write"` daje prawo edycji bez dodatkowego pytania
  Parley. Wewnętrzne ograniczenia danego CLI nadal obowiązują.

Agent może też przerwać pracę i zwrócić pytanie tak/nie. Monitor oznaczy
go `?`. Gdy koordynator wywoła `wait`, Parley poprosi klienta MCP o formularz
w głównym czacie. Tylko jawne zaznaczenie zgody i akceptacja pozwalają
kontynuować. Pytanie nie zajmuje miejsca w limicie procesów. Odmowa lub
anulowanie formularza kończy daną turę. Przy braku obsługi formularzy
`needs_confirmation` pozostaje widoczne do zatrzymania zadania.
Polityka Codexa `never` może automatycznie odrzucić formularz.

Parley nie przechwytuje natywnych dialogów CLI o logowanie, dostęp do systemu
czy konkretne wywołanie narzędzia. Pytanie agenta wznawia pracę w nowym procesie
z treścią zadania i decyzją użytkownika. Nie podawaj haseł ani tokenów.

### Pamięć, delegowanie i ustawienia

- Domyślne `persistent: true` oznacza jedną natywną rozmowę na agenta.
  Kolejny proces CLI wznawia ją po dokładnym ID przez `codex exec resume`,
  `claude --resume`, `pi --session` lub `agy --conversation`. Kontekst i jego
  kompresję obsługuje CLI. Limit 32 KiB odpowiedzi dla koordynatora nie ucina
  natywnej historii. Własne adaptery tekstowe dostają zapis wcześniejszych
  zadań i zwróconych odpowiedzi, bo nie udostępniają protokołu sesji.
- `clear_memory: true` lub zmiana CLI rozpoczyna nową rozmowę przy kolejnym zadaniu.
  Nie usuwa to starych plików historii CLI. `persistent: false` wyłącza
  kontynuację i zachowuje w zapisie Parley tylko profil danej roli.
- Zmiana modelu lub effortu działa od następnej tury. `restart: true`
  przerywa proces i ponawia zadanie natychmiast. Już wykonane operacje
  nie są cofane i mogą się powtórzyć.
- `parent` wskazuje nadrzędną rolę. `delegate: true` pozwala tworzyć
  potomków z tym samym CLI, modelem i zakresem uprawnień. Rodzic zwalnia
  miejsce, czeka na wyniki i dostaje je wspólnie do podsumowania.
  `peers` to lista dozwolonych odbiorców w tej sesji. Dla rozmowy w obu
  kierunkach ustaw obie listy. Agent bez edycji nie może wysłać wiadomości
  do agenta z edycją. Komunikacja odbywa się między turami.
- `update` bez nazwy przyjmuje `max_parallel` (1–64, domyślnie 4)
  i `max_depth` (1–16, domyślnie 3). Bezpośredni podwładni mają poziom 1.
  Limit zespołu wynosi 64 role. Jedna tura trwa do 5 minut i zwraca do
  32 KiB. Jedno zlecenie ma wspólny budżet 24 automatycznych wiadomości,
  delegowań i pytań, co ogranicza zapętlenia.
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

Dziennik rozróżnia utworzenie i odtworzenie agenta, decyzje o zgodach,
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

Monitor otwarty przez Parley czeka wyłącznie na ID przekazane przez koordynatora.
Ręcznie uruchomione `parley monitor` wybiera jedyną aktywną sesję, a przy
kilku wyświetla listę z ID, CLI i rolami. Wybierz strzałkami i Enterem.
Monitor pozostaje przy wybranym zespole, nawet gdy inny rozpocznie pracę.

```bash
parley monitor 5b3e8b01f62a     # konkretne ID Parley
parley monitor --all            # wszystkie sesje w tym katalogu
parley monitor --once           # migawka wszystkich bez pytania
parley monitor --once 5b3e8b01f62a
```

Przekierowane wyjście działa tak samo jak `--once`.
Każdy korzeń oznacza osobny serwer zespołu w tym katalogu. Monitor jest
tylko do odczytu. Pokazuje nazwę, CLI, model, effort, rolę, czas i ostatnią
czynność zgłoszoną przez CLI. Jeśli CLI nie podało modelu lub effortu,
widać ustawienie z zadania albo „domyślny”. Monitor nie odczytuje
rozmowy koordynatora. Wąskie panele mają układ wielowierszowy.

Strzałki ↑/↓ lub j/k wybierają agenta. Enter powiększa szczegóły i wraca do drzewa.
Klawisz q zamyka sam monitor. Do jednorazowego podglądu służy
`./dist/parley monitor --once`. Czas przy zdarzeniu liczony jest od startu
agenta, najnowsze zdarzenie jest u góry. Monitor używa palety terminala.

Kolumna `TOKENY` pokazuje zużycie agenta od utworzenia roli. W szczegółach widać
wejście, odczyt z cache (już wliczony w wejście), wyjście i sumę bieżącej lub ostatniej
tury. Nagłówek sumuje raporty podagentów, także usuniętych. Obejmuje tylko dane
przekazane przez CLI. Pomija koordynatora i adaptery tekstowe. Znak `—` oznacza
brak raportu. Liczniki zostają po `parley resume`, również dla ról bez pamięci.

Parley odświeża liczby po otrzymaniu raportu. Claude i Antigravity mogą zgłaszać
wyniki częściowe, Pi raportuje wiadomości, a `codex exec` podaje zużycie po turze.
Podsumowanie CLI zastępuje częściowe liczby tej samej tury. To suma przetworzonych
tokenów, niezależna od limitu kontekstu i ceny. Dokładne wartości są też w
`monitor --once` i w odpowiedziach MCP (`list` zwraca sumę w `usage`, a każdy agent
ma `usage` i `turn_usage`).

Podczas pracy zespół atomowo aktualizuje plik w prywatnym katalogu
`/tmp/parley-team-…` (0700). Zawiera on m.in. skrót zadania, nazwy modeli,
ostatnie 24 zdarzenia, ścieżki, wzorce wyszukiwania i ewentualny komunikat
błędu. Po normalnym wyjściu proces usuwa plik. Otwarty monitor zachowuje
ostatni widok do pojawienia się nowej sesji. Po awarii osierocone pliki
usuwa kolejne uruchomienie monitora w tym katalogu.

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
