# Pochodzenie zapisów

Pliki powstały 2026-12-27 na macOS z dwóch osobnych kompilacji.

| Katalog | Tag | Commit |
|---|---|---|
| 0.18.1 | v0.18.1 | ba9b7430160fc9d13f5fc42465f57b7f326b9121 |
| 0.19.0 | v0.19.0 | 019c1dbf7e43763f896c985cd9e22e122570dad0 |

W każdym przypadku lista z `git ls-tree -r --name-only TAG Cargo.toml Cargo.lock src`,
zawartość z `git show TAG:PLIK` do osobnego katalogu tymczasowego. Kompilacja
`cargo build --offline --locked --manifest-path KATALOG/Cargo.toml` przy
CARGO_TARGET_DIR ustawionym na bezwzględną ścieżkę target/kontrakt. Kopia
binarki po każdej kompilacji, weryfikacja `--version`. Wygenerowano odrębne
dane z każdym programem. Wyczyszczone środowisko, tymczasowy HOME będący
także cwd, wyłącznie syntetyczne polecenia i odpowiedzi. W PATH przed
/bin i /usr/bin były atrapy codex, claude i curl. Bez kont i sieci.

- `memory enable --no-semantic` dało memory.json. Trzy osobne uruchomienia
  z nowymi HOME i cwd `/`, `/usr` i `/usr/bin` dały nazwy katalogów projektów
  zapisane w teście. To odczyt rzeczywistych kluczy obu tagów.
- Dwa procesy `team serve --id` z PARLEY_RUN równym własnemu ID, odpowiednio
  compatteam i fixturepeer. W pierwszym MCP z _meta.threadId=compatthread,
  update max_parallel=2, max_depth=4 i oddzielne team_permissions=read-only.
  spawn uruchomił reader (Codex) i review (Claude, parent=reader).
  Atrapy zwróciły natywne zdarzenia JSONL. Reader zgłosił native-test,
  „fixture answer” i 100+22 tokeny, w tym 10 z cache. Review zgłosił
  fixture-claude i obiekt confirm z „Continue test?”. Odczyt wait tylko
  dla reader, list do zakończenia review, update save_template=compat.
  Drugi zespół wysłał „fixture note” przez message. Zamknięcie stdin obu
  procesów dało team.json, template.json, journal.jsonl, mail i memory.

JSON sformatowano, katalog tymczasowy zastąpiono przez /fixture.
Dzienniki zachowują testowe PID i czasy. Pliki SQL to logiczne
zrzuty `sqlite3 .dump` z dopisanym odczytanym user_version. Pominięto
writable_schema i tworzenie automatycznej tabeli sqlite_sequence. Dla FTS5
zamiast wewnętrznych stron indeksu wyeksportowano oryginalny CREATE VIRTUAL
TABLE i rekordy parts z rowid przez SQLite quote(). Wzorce nie wymagają WAL.
Testy tworzą bazy od nowa i podstawiają własne cwd tylko w kopii migawki.

## pulse

Po jednej turze z 2027-01-01, w pustym katalogu tymczasowym: trzy odczyty,
`sleep 30`, plik na 300 słów, odpowiedź na 200 słów. Każdy wiersz to zdarzenie
ze standardowego wyjścia i czas od startu w ms.

| Plik | CLI | Model |
|---|---|---|
| claude.jsonl | 2.1.358 | haiku, low |
| codex.jsonl | 0.180.0 | gpt-6-luna, low |
| agy.jsonl | 1.6.7 | gemini-4-hydrogen-low |
| pi.jsonl | 1.10.0 | brak: atrapa serwera |

W pi.jsonl zdarzenia pochodzą z prawdziwego CLI, ale treść i tempo (220 znaków
na sekundę) nadał skrypt udający serwer. Nie służy do oceny tempa modelu.

Zostały typy, stany, nazwy narzędzi i liczby. ID ponumerowano, inne teksty
zastąpiono taką samą liczbą znaków „x”. Usunięto zdarzenia o limitach konta,
treść zdarzeń `system`, koszty oraz listy zainstalowanych dodatków.
