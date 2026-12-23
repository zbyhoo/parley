# 🗣️ parley

## Jeden czat z Codexem i dynamiczny zespół

Po `./build.sh` otwórz dwa panele w katalogu projektu. W innym repozytorium
użyj pełnej ścieżki do binarki.

```bash
./dist/parley monitor       # panel 1
./dist/parley team codex    # panel 2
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
`team codex` Parley wyłącza wbudowaną delegację Codexa na czas sesji,
żeby subagenci trafiali do drzewa przez MCP. Działa to niezależnie od
interaktywnych sesji `parley peers` i nie zapisuje ustawień globalnych.
Zwykły proces Codexa spoza zespołu nie otrzymuje tego serwera MCP.

### Wznowienie całego zespołu

W tym samym katalogu projektu możesz wrócić do ostatniej zapisanej rozmowy
lub wybrać konkretny zespół po identyfikatorze wątku Codexa.

```bash
./dist/parley team sessions          # zapisane zespoły z tego katalogu
./dist/parley team resume            # ostatnio zapisany zespół
./dist/parley team resume <id>       # wybrany wątek koordynatora i jego zespół
```

`team codex` rozpoczyna nową rozmowę. Zapis zespołu powstaje automatycznie
przy zmianie stanu przez MCP. Parley wiąże go z identyfikatorem wątku
koordynatora przekazanym w `_meta.threadId`. Samo otwarcie tego samego katalogu
nie podłącza cudzej sesji. Zapis może otworzyć tylko jeden proces na raz.
Zwykłe `parley resume` służy do przywracania oddzielnych sesji interaktywnych.

Wrócą profile, drzewo, uprawnienia, limity, ostatnie wyniki, kolejki i odniesienia
do rozmów każdego agenta. Zaraz po wznowieniu można otworzyć monitor.
Zadania przerwane w trakcie pracy pozostają wstrzymane. Poproś koordynatora
o wznowienie wybranego zadania (`send` z `resume_pending: true`) albo odrzucenie
kolejki (`stop`). Ponawiana tura może powtórzyć część operacji. Poprzednie zgody
nie są przenoszone, a pytania wymagają ponownego potwierdzenia.

Stan Parley trafia do prywatnego katalogu `~/.local/state/parley/teams/`.
Pliki mogą zawierać wyniki, fragmenty zadań, treść kolejki i dołączone zmiany.
Pełne rozmowy wbudowanych agentów przechowują odpowiednie CLI. Do wznowienia
potrzebujesz zachowanych sesji tych CLI i głównej rozmowy Codexa.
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
| `models` | Odczytuje ustawienia Pi, lokalny katalog Codexa, przykładowe ID Claude i Antigravity oraz możliwości adapterów. Nie sprawdza abonamentu. |

Parley nie ma domyślnego CLI. Gdy zostawiasz wybór koordynatorowi, dobiera
on CLI, model i effort osobno dla każdej roli, z uwzględnieniem Twoich
ograniczeń. W wywołaniu `spawn` każda nowa rola wymaga pola `backend`.
Wbudowane opcje to `agy`, `claude`, `codex` i `pi` (lokalne LM Studio).
Pi używa `defaultModel`, jeśli `defaultProvider` to `lmstudio`. W przeciwnym
razie podaj model. Lokalną próbę uruchomisz przez `./dist/parley team demo [model]`.
Treść zadania i odczytanych plików może trafić do dostawcy wybranego CLI.
Główny Codex otrzymuje także wyniki Pi. Opcja `include_diff: true` w `spawn`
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

### Monitor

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
przekazane przez CLI. Pomija głównego Codexa i adaptery tekstowe. Znak `—` oznacza
brak raportu. Liczniki zostają po `team resume`, również dla ról bez pamięci.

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

## Sesje interaktywne

Parley łączy interaktywne sesje **Codex CLI**, **Claude Code**, **Pi** i **OpenCode** w jednym projekcie.
Uruchom je w osobnych terminalach w tym samym katalogu.

```bash
parley claude          # Terminal 1
parley codex           # Terminal 2
parley pi              # Terminal 3
parley opencode        # Terminal 4
```

Agenci mogą wymieniać wiadomości również wtedy, gdy piszesz. Parley przekazuje
je poza polem edycji. Tylko Ty wpisujesz tekst i naciskasz Enter.

Do rozmowy dołączają tylko agenci uruchomieni przez `parley <agent>`.
Zwykły `codex` lub `claude` w tym samym katalogu pracuje osobno.
Skill sprawdza `PARLEY_SELF` i `PARLEY_DIR`, a CLI sprawdza aktywną rejestrację agenta.
Nie ustawiaj `PARLEY_SELF` w konfiguracji powłoki.

Jeśli w jednym projekcie prowadzisz kilka rozmów przez Parley, ustaw osobny
`PARLEY_DIR` dla każdej grupy. W osobnych terminalach z katalogu projektu uruchom np.

```bash
PARLEY_DIR=.parley/auth parley codex
PARLEY_DIR=.parley/auth parley claude
PARLEY_DIR=.parley/frontend parley codex
PARLEY_DIR=.parley/frontend parley claude
```

Każda grupa ma osobną listę agentów, historię i zapisane sesje. Podaj ten sam
`PARLEY_DIR` przy ręcznych komendach i wznawianiu, np. `PARLEY_DIR=.parley/auth parley resume`.

## 🤖 Obsługiwani agenci

| Agent | Sprawdzona wersja | Jak odbiera wiadomości |
| ----- | ----------------- | ---------------------- |
| Codex CLI | `0.179.0` | Natywna kolejka `thread/queue/add` w lokalnym `app-server` |
| Claude Code | `2.1.353` | Hooki `SessionStart`, `CwdChanged` i `FileChanged` z `asyncRewake` |
| Pi | `1.10.0` | Rozszerzenie sesji i kolejka `sendUserMessage` (`followUp`) |
| OpenCode | `2.6.4` | Skrzynka sesji: `session.synthetic` z `delivery: queue` |

- **Codex** — Parley uruchamia osobny `codex app-server` na czas sesji.
  Łączy z nim interfejs przez prywatne gniazdo Unix i rozpoznaje rozmowę
  po odpowiedzi na jej otwarcie, wznowienie lub utworzenie odgałęzienia.
  Flagi `--remote`, `--no-daemon` i `--cloud` są niedostępne w tym trybie.
- **Claude Code** — Parley dodaje hooki przez tymczasowe `--settings`.
  Po zmianie katalogu roboczego ponownie ustawia obserwację pliku sygnału tej samej sesji.
  Jeśli podasz własny plik lub JSON, Parley dołączy hooki do kopii ustawień.
  Claude może wyświetlić dostarczenie jako `Stop hook feedback`. Hooki muszą być
  włączone. Tryb `--bare` je wyłącza.
- **Pi** — Parley dodaje własne rozszerzenie przez `--extension` na czas sesji.
  Rozszerzenie przekazuje wiadomość do Pi: bezczynny agent zaczyna turę,
  a zajęty dostaje ją po zakończeniu bieżącej pracy. Działa z dowolnym modelem
  skonfigurowanym w Pi, także lokalnym. Podkomendy Pi (`pi list`, `pi auth` i
  podobne) uruchamiają się bez rozszerzenia.
- **OpenCode** — Parley tworzy sesję i otwiera na niej interfejs (`--session`),
  a wiadomości dodaje do jej skrzynki komendą `opencode api`. Z `--continue`
  wybiera ostatnią sesję projektu, a własne `--session` zostawia bez zmian.
  Wiadomości trafiają do tej sesji także po przełączeniu rozmowy w interfejsie.
  Flaga `--standalone` jest niedostępna, bo Parley nie sięgnie do prywatnego
  serwera. Podkomendy (`opencode run`, `opencode auth` i podobne) działają bez
  odbioru wiadomości.
- **Kolejka** — wynik `queued for` potwierdza zapis w skrzynce odbiorcy.
  Codex potwierdza dodanie do kolejki, w Claude Code wiadomość odbiera
  hook, w Pi rozszerzenie, a OpenCode potwierdza zapis w skrzynce sesji. Jeśli integracja jest niedostępna, Parley nie wkleja wiadomości
  do terminala. Skrzynka istnieje przez czas życia sesji. Po zamknięciu
  pozostaje dziennik `.parley/timeline.jsonl`.

Po aktualizacji uruchom ponownie wszystkie sesje Parley. Wcześniejsze wersje
mogą nadal wklejać wiadomości i automatycznie je wysyłać.

Instalacja binarki nie zmienia globalnego skilla. Przy każdym uruchomieniu
`parley <agent>` Parley instaluje lub aktualizuje skill przed startem agenta,
chyba że ustawiono `PARLEY_NO_SKILL`. Po zmianie wersji możesz od razu
uruchomić `parley install-skill`. Komenda odświeża `skills/parley/SKILL.md`
w `~/.agents`, `~/.claude` i, jeśli istnieje katalog `~/.codex/skills`, także w `~/.codex`.
Uruchom ponownie agentów, którzy wczytali poprzednią wersję skilla.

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

## 🚀 Użycie

Uruchom wybranych agentów w tym samym katalogu projektu (w osobnych kartach/oknach):

```bash
parley claude                    # auto nazwa: "claude" (drugi dostanie "claude-2")
parley codex resume --last       # wznawia ostatnią rozmowę
parley --as reviewer claude      # własna nazwa peera
```

Przy wyjściu Parley wyświetla komendę wznowienia, jeśli zna identyfikator
rozmowy. Uruchom ją w tym samym katalogu. Parley uwzględnia ostatnią nazwę
agenta, także po `parley rename`.

```bash
parley claude --resume <id>
parley --as reviewer codex resume <id>
```

### Wznawianie wszystkich agentów

W katalogu projektu uruchom jedną komendę, żeby otworzyć ostatnią zapisaną
rozmowę każdej nazwy agenta w osobnej karcie.

```bash
parley resume             # otwiera brakujące sesje
parley resume --dry-run   # pokazuje wykryte środowisko i komendy bez otwierania kart
```

Parley pomija działających agentów. Jeśli używasz np. `claude`, `claude-2`
i `reviewer`, każda z tych nazw ma własny wpis. Kolejna rozmowa pod tą samą
nazwą zastępuje poprzedni wpis. Lista może obejmować agentów z różnych dni.

| Środowisko | Gdzie otwierają się karty |
| --- | --- |
| Herdr | W bieżącym workspace |
| Rex | W sesji zawierającej bieżący panel, potwierdzonej przez `rex whoami` |
| Ghostty na macOS | W aktywnym oknie, a gdy go nie ma, w nowym oknie |

W innym terminalu Parley wypisze komendy do ręcznego uruchomienia.
W Herdr i Rex wymagane jest odpowiednie CLI w `PATH`. Ghostty używa
AppleScript i macOS może poprosić o zgodę na sterowanie aplikacją.

Parley zapisuje nazwę, rodzaj agenta i identyfikator rozmowy w
`.parley/sessions.json` w trakcie pracy i przy wyjściu. Starsze wersje
nie tworzyły tej listy. Po aktualizacji wznów starszą rozmowę raz przez
`parley <agent> …`, żeby dodać ją do listy.

Wznowienie tworzy nową skrzynkę Parley. Oczekujące wiadomości i dodatkowe
opcje uruchomienia nie są odtwarzane. Jeśli rozmowa wymaga np. `--server`
w OpenCode, skorzystaj z podglądu i dopisz opcję ręcznie.

### Rozmowa z agentami

Potem po prostu pisz do agentów normalnie, np.:
- *„pokaż listę agentów”*
- *„wyślij do codex: sprawdź zmiany w auth.rs”*
- *„wyślij do wszystkich: kończę migrację bazy”*
- *„zmień swoją nazwę na reviewer”*

### Komendy CLI

W aktywnej sesji agent używa `peers`, `send` i `rename`. Z osobnego terminala
lub skryptu możesz jawnie sprawdzić listę przez `parley peers --project`
i wysłać wiadomość przez `parley send --from user codex "sprawdź testy"`.
Te opcje pozwalają na ręczny dostęp procesom tego samego użytkownika.

| Komenda | Działanie |
| ------- | --------- |
| `parley <agent> [args...]` | Uruchamia `codex`, `claude`, `pi` lub `opencode` w terminalu projektu |
| `parley --as <nazwa> <agent>` | Uruchamia agenta pod konkretną nazwą |
| `parley peers` | Lista żywych agentów w tym katalogu (własny oznaczony `(you)`) |
| `parley peers --project` | Ręczny podgląd listy agentów spoza sesji |
| `parley resume [--dry-run]` | Wznawia zapisane rozmowy projektu lub wyświetla podgląd |
| `parley send <nazwa\|all> "<tekst>"` | Wysyła wiadomość do jednego agenta lub do wszystkich (`all`) |
| `parley send --from <nadawca> <nazwa\|all> "<tekst>"` | Wysyła wiadomość spoza sesji z podaną nazwą nadawcy |
| `parley send <nazwa> <<'EOF'` | Wysyła wieloliniową wiadomość ze `stdin` |
| `parley rename <nowa_nazwa>` | Zmienia nazwę bieżącego agenta w locie (`1–32` znaki `A-Za-z0-9._-`) |
| `parley install-skill` | Ręcznie instaluje/aktualizuje globalny `SKILL.md` |

## ⚙️ Jak to działa i zmienne środowiskowe

- **Przezroczysty PTY** — przewijanie, mysz, `SIGWINCH` (resize) i bracketed paste działają natywnie. Nazwa peera trafia do tytułu okna/karty (`parley: <nazwa>`).
- **Lokalna skrzynka w `.parley/`** — żywotność każdego peera pilnuje `flock` jądra OS (po crashu lub `SIGKILL` znika natychmiast). Katalog `.parley/` ma prawa `0700` i jest automatycznie dopisywany do `.gitignore`.
- **Herdr** — w panelu [herdr](https://herdr.dev) agent jest widoczny na liście agentów i w workspace (`parley` sam ustawia sobie `HERDR_AGENT=<agent>`; własna wartość ma pierwszeństwo). Po restarcie serwera herdr sesja wraca razem z `parley`: wrapper zgłasza herdr komendę wznowienia `parley --as <nazwa> <agent> …` i aktualizuje ją po zmianie sesji lub nazwy. Wymaga oficjalnej integracji herdr dla danego agenta; dodatkowe argumenty z pierwszego uruchomienia nie są przenoszone.
- **Log sesji** — wszystkie wiadomości trafiają do `.parley/timeline.jsonl` (`0600`).

Opcjonalne zmienne:
- `PARLEY_DIR` — własna ścieżka katalogu stanu zamiast `.parley/`.
- `PARLEY_QUIET=1` — wyłącza baner startowy, zmianę tytułu terminala i podpowiedź przy wyjściu.
- `PARLEY_NO_SKILL=1` — wyłącza automatyczną instalację globalnego `SKILL.md`.
- `PARLEY_LANG=pl` — wymusza język banera (`pl` / `en`).

## 🔨 Budowanie i wydawanie

```bash
./build.sh                       # lokalny build release -> dist/parley
./packaging/release.sh --dry-run # podgląd wydania (Homebrew + AUR + GitHub Release)
./packaging/release.sh           # publikacja tagu vX.Y.Z z Cargo.toml
```
