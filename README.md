# 🗣️ parley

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
