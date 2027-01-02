# Zgodność Parley

## Grok Build i własny adapter grok

Nazwa `grok` jest zarezerwowana dla Grok Build 2.x `[unified]`. Jeśli był to
Twój adapter, zmień jego nazwę w `~/.config/parley/adapters.json` i w szablonach
zespołów. Parley nie zmienia tych plików. Przy `grok_reselect` wybierz ponownie
model i podaj `clear_memory: true` w `update`. Aby nadal używać adaptera,
wskaż jego nową nazwę w `backend`. Dla wbudowanego Groka wybierz `grok-4.7`
i pomiń `effort`.

Natywna sesja agenta zostaje w Groku. Wyczyszczenie pamięci w Parley
odłącza ją od roli. Zmiana profilu piaskownicy, zmiana katalogów `--add-dir`
zarządcy Grok lub brak zapisu profilu w starszym stanie oznacza nową rozmowę. Czat zarządcy wznawiaj przez
`parley resume ID` z tym samym katalogiem `GROK_HOME`. Zapis zespołu Groka
przechowuje ten katalog w opcjonalnym polu `grok_source`. Starsze zapisy
bez tego pola pozostają czytelne.

`parley grok` wymaga terminala do utworzenia zespołu. Wybierz folder, któremu
ufasz, i sprawdź, czy działają w nim hooki. Zarządca zapisuje stan poza projektem,
więc obsługuje wyłącznie wyłączoną piaskownicę Groka (`off` lub `disabled`).
Parley zachowuje ograniczenia agentów. Jeśli nie potrafi przenieść danego
ograniczenia do innego CLI, odmawia uruchomienia takiego agenta i podaje
nazwę ograniczenia.

Okna Parley z tym samym katalogiem źródłowym korzystają ze wspólnego profilu
w `~/.local/state/parley/grok`. Parley uwzględnia zaufane foldery użytkownika,
ale samo nie zatwierdza folderu. Odtwarza `config.toml` przy starcie, bez
komentarzy, i dodaje serwer `parley_team`. Zmiany ustawień w tym oknie nie trafiają do oryginału.
Wykrycie tokenu wpisanego wprost w konfiguracji zatrzymuje start. Użyj
odwołania `${NAZWA}`. Samo `$NAZWA` wystarcza tylko w poleceniach i argumentach,
które czyta powłoka. Agenci dostają zmienne środowiskowe z chwili otwarcia
okna. Jeśli system nie pozwala ich odczytać, dostają tylko te, które Grok
przekazał serwerowi MCP. Sesje, MCP, wtyczki i osobiste hooki
pozostają dostępne. Instrukcje zarządcy trafiają przez MCP bez dodatkowego `--rules`.

Grok może zgłosić tryb `acceptEdits` jako `default`. Aby cofnąć zgodę
ze startu, użyj `parley resume ID --permission-mode default`. W trakcie pracy
to wiadomość użytkownika wybiera zespół spośród rozmów otwartych w oknie.
Po wyniki z tła wróć do tej rozmowy w tym samym oknie i napisz w niej.
Bez powłoki albo w sesji prywatnej poproś wprost o sprawdzenie wyników.
[Opis budzenia w Groku](events.md#6-budzenie-czatu-i-prywatność).

## Przejście z 1.x do 2.0.0

Wersja 2.0.0 usuwa `parley service` z `parley_service` i `parley wait`,
`parley schedule`, opcję `--background` oraz `ps`, `attach`, `detach`
i `stop`. Umowa 1.x gwarantuje udokumentowane polecenia, dlatego zmiana
wymaga nowej wersji głównej. Narzędzie MCP `wait()` w czacie, powiadomienia
i budzenie zarządcy działają nadal.

Przed aktualizacją z 1.x wstrzymaj integracje usługi, zakończ zadania
i zatrzymaj harmonogramy (`parley schedule stop` lub zakończ `schedule run`
w jego terminalu). Dawne sesje w tle znajdziesz przez `parley ps`
w katalogu projektu. Wróć przez `parley attach ID`, zamknij czat po zapisie
i sprawdź `parley sessions`.

Załadowaną usługę wyłącz na macOS przez
`launchctl bootout "gui/$(id -u)/org.parley.runtime"`, a na Linuksie przez
`systemctl --user disable --now parley.service`. Przed podmianą programu
wykonaj `parley service uninstall` tą samą binarką 1.x, która zainstalowała
usługę, a na Linuksie także `systemctl --user daemon-reload`. Jeśli stary
program odmawia usunięcia zmienionej jednostki, przenieś zweryfikowany plik
autostartu poza katalog logowania i sprawdź, czy wykonawcy zakończyli pracę.
Dane w `~/.local/state/parley` pozostają na dysku. Zapisane zespoły
wznowisz przez `parley resume ID`.

Dalsza część opisuje umowę i formaty 1.x. Fragmenty o usłudze, harmonogramie
i sesjach w tle mają znaczenie historyczne.

## Zgodność 1.x

Parley 1.x na macOS i Linuksie odczytuje zapisy z **0.18.1, 0.19.0
i wcześniejszych wydań 1.x**. Możesz wznowić zespół w tym samym katalogu
przez `parley resume ID`. Wersja 1.x zachowuje udokumentowane polecenia,
nazwy narzędzi MCP oraz znaczenie i typy ich pól. Gwarancja odczytu działa
w kierunku aktualizacji.

## Przejście z 0.19.0 na 1.0

| Jeśli korzystasz z… | Co zmienić lub sprawdzić |
|---|---|
| `list()` | W obiekcie nadal są `agents`, `settings` i `usage`. Wpisy agentów są krótsze. Pełne dane wszystkich otrzymasz przez `list({"detail":true})`, jednego przez `list({"name":"anna"})`. Alias `list_agents` zachowuje pełną tablicę. |
| `wait` | `wait()` czeka na zdarzenia całego zespołu. Imienne oczekiwanie może wrócić z `interrupted: true`, gdy inny agent zgłosi problem lub nadejdzie powiadomienie o zgłoszeniu. Wskazany agent może nadal pracować. |
| Odpowiedzi MCP | Czytaj także drugi blok tekstowy. `inspect` pokazuje operacje, podsumowania tur i podgląd wyniku. Pytanie odczytasz przez imienne `wait`. |
| `inbox` | Jedna strona zawiera do 10 wiadomości. `remaining` podaje liczbę dalszych wiadomości. Potwierdzaj odebrane wiadomości pojedynczo. |
| Zespołów i szablonów | Opcjonalne `group` pozostaje w profilach i odpowiedziach 1.x dla zgodności. Monitor pomija tę wartość. Starsze profile działają bez zmian. Brak adaptera wyłącza tylko role, które go używały. Po błędzie zapisu praca trwa, ale zamknięcie sesji przed udanym zapisem grozi utratą najnowszych zmian i zdarzeń. |
| Budzenia czatu w Claude Code | Nasłuch trwa około godziny od zakończenia tury zarządcy. Później nadal działają powiadomienia systemowe. |
| Budzenia czatu w Codexie | Po aktualizacji do 1.0 zatwierdź ponownie hooki Parley, gdy Codex o to poprosi. Sprawdź ich stan przez `/hooks`. Bez zatwierdzenia zarządca się nie obudzi, ale nadal działa domyślne powiadomienie systemowe. |
| Powiadomień | W zwykłej sesji Parley powiadamia po zakończeniu pracy zespołu lub gdy potrzebna jest uwaga użytkownika i zarządcy nie da się obudzić. Bez danych z hooków przypomina o nieodebranym zdarzeniu po 60 sekundach. Turę bez zgłoszonego końca uznaje za zakończoną po 10 minutach bez aktywności. `parley notify on` obejmuje też sesje prywatne, usługę i harmonogram. W sesjach prywatnych i w usłudze pomijane są nazwy projektu i agenta. `parley notify off` wyłącza wszystkie powiadomienia w projekcie. |
| Prywatności | `--private` wyłącza także zgłoszenia i budzenie bezczynnego czatu. Statystyki MCP pomijają prywatne tury i dawne wpisy bez informacji o udostępnieniu. Wbudowani agenci korzystają z konfiguracji CLI, także w sesji prywatnej. Zarządca w trybie tylko do odczytu wyłącza im dostęp do MCP. |
| Narzędzi agentów | `models` zwraca `configured_mcp_servers`, a `list` dodaje `access`. Nazwy pochodzą z plików i nie potwierdzają połączenia. Claude Code poza trybem tylko do odczytu wymaga wersji 2.1.259 lub nowszej. Odmowa może zawierać `denied_action`, `denied_actions` i `denial_hint`. Do obsługi błędów używaj pola `code`, bo surowe komunikaty CLI mogą zawierać sekrety. |
| Współpracy między sesjami | Zwykła sesja 0.19.0 pozostaje widoczna po aktualizacji. Jeśli starszy serwer pomija pole `private`, nowe sesje nie widzą jego zespołu w `activity` i nie mogą do niego pisać przez `message`. Uruchom wtedy sesję ponownie w nowej wersji Parley. |

## Kopia i powrót do 0.19.0

1. **Przed aktualizacją** zamknij sesje, także te w tle. Zatrzymaj usługę
   i harmonogram. Zachowaj prywatną kopię całych katalogów
   `~/.local/state/parley` i `~/.config/parley` razem z plikami pobocznymi
   SQLite. Zachowaj też dostęp do programu w wersji 0.19.0.
2. Przed powrotem zatrzymaj te same procesy w 1.x. Zrób osobną kopię
   bieżącego stanu. Przywróć oba katalogi sprzed aktualizacji w całości,
   bez mieszania plików z różnych wersji. Uruchom program w wersji 0.19.0
   i sprawdź `parley --version` oraz `parley sessions` w katalogu projektu.
3. W przywróconej kopii nie będzie nowszych tur, zgłoszeń, zadań ani zmian
   ustawień. Przywrócenie stanu Parley nie cofa zmian w plikach projektu.
   Historie dostawców są osobne. Zapis zespołu nie odtworzy usuniętej
   rozmowy CLI.

**Bez kopii** 0.19.0 może otworzyć zespół bez grup, ale przy kolejnym
zapisie traci kolejkę zdarzeń, nowe liczniki i historię tur agentów.
Profil z polem `group` zostanie odrzucony, również w zaplanowanej zmianie
profilu (`next`) i w szablonie. Ten sam numer zapisu nie gwarantuje
odczytu przez starszy program. Także 0.18.1 odrzuca profil z 0.19.0
z polem `explicit_model`, choć oba zapisy mają `version: 1`.

## Interfejsy

W całej linii 1.x zachowujemy udokumentowane nazwy, sens argumentów, jednostki,
opublikowane pola i ich typy. Można dodawać opcjonalne parametry, pola odpowiedzi,
narzędzia, stany oraz kody. Klient pomija nieznane pola odpowiedzi, traktuje
nieznany stan jako nierozstrzygnięty i nie ponawia samodzielnie operacji.
`null` licznika oznacza brak pomiaru. Nie parsuj napisów dla człowieka.
Zmiana obowiązkowego parametru, usunięcie pola lub zmiana jego znaczenia
wymaga kolejnej wersji głównej. Walidacja błędnych danych i usuwanie
wycieków mogą być zaostrzane także w poprawkach.

| Zakres | Co pozostaje dostępne |
|---|---|
| Start | `parley`, `--help`, `--version`, `codex`, `claude`, `pi`, `demo [model [effort]]`, `sessions`, `resume [id]`. Opcje Parley to `--private`, `--no-monitor`, `--team-write`, `--background`. Przy starcie podaj je przed opcjami CLI. `resume` przyjmuje opcjonalne ID i opcje Parley, a po 1.0.1 także następujące po nich opcje uprawnień CLI i `--add-dir`. AGY i adaptery są wykonawcami. |
| Zgodność CLI | Prefiks `parley team` dla wcześniejszych wywołań, m.in. `team sessions`, `team resume`, `team codex -- …`. Obsługa ponownego połączenia istniejących launcherów z `team serve`. |
| Obserwacja | `monitor [id\|--local\|--all]`, `--project TEKST` (fragment nazwy lub co najmniej 8 początkowych znaków klucza), `--history`, `--once`, `logs [id]` z `--path`, `--agent`, `--json`, `stats [--json]`, `models [--json]`, `models --refresh`, `quota [--json]`. |
| Tło | `ps`, `attach ID`, `detach ID`, `stop ID`, `notify on\|off\|status`. Identyfikatory właściwe dla projektu. |
| Stan projektu | `memory`, `schedule`, `service`, `wait --id ID --json` według sekcji poniżej. Od 1.0 `requests link KATALOG\|list\|unlink KLUCZ`. Dodano `requests block KLUCZ` i `requests unblock KLUCZ`. |

W poleceniach `parley codex`, `parley claude` i `parley pi` samodzielne
`--` trafia do CLI. Parley rozpoznaje `--sandbox read-only`
i `-c 'default_permissions=":read-only"'` Codexa oraz
`--permission-mode plan` Claude Code tylko przed `--`. Dawne `--team-write`
nie znosi tych ograniczeń.

Po 1.2.0 agent zawsze ma prawa zarządcy, także w innym CLI. Schematy MCP
nie zawierają już `permissions` ani `team_permissions`. Dawne wywołania
z tymi polami działają, ale pola nie mają skutku, a `update` dodaje `note`.
Wartości zapisane w zespołach i szablonach są pomijane przy wczytaniu.
`settings.team_permissions` zastąpiło `settings.mode` z wartością
`read-only`, `ask`, `edits`, `auto` lub `full`. Pole `permissions` agenta
pokazuje prawa bieżącego procesu. Serwer przyjmuje dawną opcję `--read-only`
z otwartych okien, ale o prawach decyduje tryb zgłoszony przez CLI.
Bez hooków zmiany trybu w trakcie sesji w Claude Code i Pi są niewidoczne.
Codex podaje swoje prawa w każdym wywołaniu MCP.

Po 1.0.1 agenci tego samego CLI dostają też opcje narzędzi zarządcy, a przy
Codexie i Pi jego pełne środowisko. Start tylko do odczytu zapisuje plik
`teams/<parley-id>.read-only` i obowiązuje przy `resume`, dopóki nie podasz
innego trybu. Zespoły zapisane wcześniej nie mają takiego pliku. W sesjach
prywatnych dochodzi hook `PreToolUse`. Codex może poprosić o jego zatwierdzenie.

Po 1.1.0 nowa rozmowa w tym samym oknie dostaje osobny zespół.
Rozpoznaje ją każdy `SessionStart` z innym ID, także po `/resume`,
a w Codexie również `threadId` wywołania MCP, dopóki nie działają hooki.
Hook i MCP muszą pochodzić z procesu zarządcy. Może go uruchomić program
pośredni, na przykład Node. Zagnieżdżone sesje są odrzucane.
Codex może poprosić o ponowne zatwierdzenie hooków.
Pi używa rozszerzenia i przed zamknięciem starego MCP czeka na zakończenie
pracy do 60 sekund, a potem anuluje zmianę rozmowy. W Claude Code i Codexie poprzednie tury kończą się
w swoim zespole, dopóki CLI utrzymuje jego proces. Nowa rozmowa nie
przejmuje kolejki zdarzeń ani pytań. `/compact` oraz operacje bez zmiany
ID pozostawiają bieżący zespół. Do wznowienia starszych zapisów służy
`parley resume ID`. Format zapisu zespołu pozostaje bez zmian.

Stabilne są udokumentowane odpowiedzi JSON i JSONL. Kolejność pól obiektu,
układ tabel, klawisze i wygląd monitora, treść wskazówek, wybór dostępnych
modeli, progi diagnostyki, częstotliwość odświeżania, ceny, wartości limitów
i opcje należące do zewnętrznych CLI mogą się zmieniać. Nie ma gwarancji
jednakowego zachowania różnych wersji lub trybów dostawcy. Kod wewnętrzny
Rusta, środowisko hooków, pliki obecności, cache i IPC usługi nie są publicznym API.

### MCP zespołu

`parley_team` używa JSON-RPC po stdio, jednej wiadomości na linię.
`initialize`, `ping`, `tools/list` i `tools/call` zachowują swoje role.
Wersję protokołu ustala initialize. Pierwszy blok tekstowy wyniku narzędzia
zawiera dotychczasową odpowiedź. Przy błędzie sprawdź `isError`.
[Kontrakt zdarzeń](events.md) określa strony, limity, potwierdzenia,
grupy, zgłoszenia i kolejność odczytu pytań. Po dostarczeniu końcowego
wyniku imienne `wait` potwierdza tylko zdarzenie kończące daną turę.
Pozostałe zdarzenia potwierdź przez `wait` z tablicą `ack` zawierającą
od 1 do 10 różnych numerów. Samo `ack` nie odczytuje pytania.

Po 1.0.1 `alternatives` w `quota` i `quota_warning` może zawierać Claude
na podstawie starszego odczytu. Taki wpis zawsze ma odpowiednik w nowym
polu `estimates` z procentem i wiekiem pomiaru. `alternatives` pozostaje
tablicą nazw dostawców. Klient, który potrzebuje tylko aktualnych odczytów,
powinien pominąć nazwy obecne w `estimates`.

| Zakres | Narzędzia |
|---|---|
| Zespół | `models`, `set_team`, `round`, `spawn`, `send`, `list`, `wait`, `update`, `stop`, `remove`, od 1.0 również `inspect` |
| Wspólny projekt | `activity`, `message`, `inbox`, `stats`, od 1.0 `request_send`, `request_list`, `request_update` w sesjach uprawnionych do zgłoszeń |
| Udostępniona pamięć | `memory_search`, `memory_recent`, `memory_context`, `memory_read` |
| Aliasy akceptowane przez całe 1.x | `spawn_agents` (tablica), `spawn_agent` (jeden profil), `assign_task` (także pole task, zachowuje odmowę przy zajętej roli), `list_agents` (pełna tablica), `wait_agent`, `stop_agent` |

Lista narzędzi zależy od trybu. Serwer ponownie sprawdza prawo dostępu przy
wywołaniu. Nie utożsamiaj potwierdzenia zdarzenia zespołu z odebraniem
wiadomości inbox, zmianą statusu zgłoszenia, odczytaniem pytania ani z kursorem
usługi. Wszystkie te identyfikatory mają osobne zakresy.

## Zapisy i migracje

Katalog stanu to `~/.local/state/parley`. Katalogi prywatne mają tryb 0700,
poufne pliki 0600. Projekt wyznacza kanoniczny katalog roboczy. Ten sam
katalog przez dowiązanie trafia pod ten sam klucz. Inna ścieżka po przeniesieniu
lub inny worktree mogą oznaczać inny projekt. Klucz to 16 małych cyfr hex.
Dla kanonicznych ścieżek obu wydań obowiązują następujące wartości.

| Ścieżka | Klucz |
|---|---|
| `/` | `bd60acb658c79e45` |
| `/usr` | `c8889bba1ca82b8d` |
| `/usr/bin` | `a4d14c7778497194` |

Wartości sprawdza rzeczywisty zapis w `tests/compat.rs`. Obecna implementacja
używa `Path::hash` z `DefaultHasher`. Nie zakładaj stałości implementacji Rust.
Zmiana wyników w nowym toolchainie wymaga zachowania starych kluczy lub
migracji wszystkich odwołań, w tym indeksów, powiązań i dzienników. Sam
klucz nie nadaje uprawnień.

- `teams/<native-id>.json` ma version 1 w obu tagach. Sprawdź wersję,
  identyfikatory, użytkownika, cwd, tryb prywatny i koordynatora przed
  wznowieniem. Jedna blokada na zespół, zapis przez plik tymczasowy i atomową
  podmianę. Zachowaj parley_id, role, relacje, dostęp, limity, usage, pytania,
  kolejki i sesje CLI. Dodatkowe pola mają domyślne wartości dla starych plików.
  W 1.0 version pozostaje 1. Przy zapisie pomijaj nowe pola o wartościach
  domyślnych, w tym group=None. Brak group oznacza null. Przy braku events
  kolejka jest pusta, next_turn to maksymalne jobs[].turn plus 1, domyślnie 1.
  Przy braku custom_limits historyczne wartości parallel=4 i depth=3 traktuj
  jako dawne domyślne. Stare pytanie bez zapisanych praw dostaje odpowiedź
  z dostępem tylko do odczytu. Nie odtwarzaj PID ani wcześniejszej zgody.
- Przerwane zadania są wstrzymane do jawnej dyspozycji. Nie odtwarzaj
  zaginionej pracy dziecka persistent=false. Zapis takiego profilu zachowuje
  turn i liczniki, pomija historię i treść rozmowy. Brak adaptera nie blokuje innych ról.
  Nie zmieniaj dostawcy ani modelu bez dyspozycji. Zobacz `choice_required`.
- `logs/<klucz>/<parley-id>.jsonl` zawiera wpisy version 1, zdarzenie,
  ts_ms i metadane. Niepełną linię można pominąć. Zachowaj możliwość odczytu
  starej historii lokalnie. Od 1.0 każdy wpis ma też pole `private`.
  Przy `PARLEY_PRIVATE=1` ma ono wartość `true`. Monitor w trybie
  nieinteraktywnym (np. `--once` i `--history --once`) pomija prywatne sesje.
  W historii wystarczy jeden wpis z `private: true`, by ukryć całą sesję.
  Brak pola w starszym wpisie oznacza nieznaną prywatność i sam w sobie
  nie ukrywa sesji. MCP stats uwzględnia wyłącznie wpisy jawnie
  współdzielone (`turn_finished` z `shared:true`). `Journal::start` korzysta
  z `session::shared(id)`. Wpis otrzymuje `shared:true`, gdy identyfikator
  zespołu jest poprawny i zgodny z `PARLEY_RUN`, `PARLEY_PRIVATE` nie ma
  wartości `1`, a zmienna `PARLEY_WORKER` nie jest ustawiona. Wpisy bez pola
  `shared` lub z `shared:false` pozostają lokalne.
- Nieznana nowsza wersja migawki albo bazy kończy operację błędem bez zmiany
  oryginału. Nie inicjalizuj jej od zera ani nie zapisuj starszym formatem.
  `sessions` pokazuje nowszą wersję zespołu w jego katalogu, także gdy
  zmienił się format jobs. Błąd wznowienia rozróżnia nowszą wersję i zły
  projekt. Przy zgodnych rozszerzeniach JSON
  uzupełniaj brakujące pola, nie zamieniaj błędnej konfiguracji w zgodę.
  Nie edytuj plików i tabel bezpośrednio podczas pracy Parley.

### SQLite

Każda baza ma niezależny `PRAGMA user_version`. Wersja 0 oznacza pusty plik
lub rozpoznany wcześniejszy schemat. Migracja przy pierwszym dopuszczonym
zapisie zachowuje dane i identyfikatory. Przed DDL i zmianą trybu dziennika
sprawdź wersję. Powtórz sprawdzenie pod blokadą. Wersję podnieś razem z udaną
zmianą schematu. Odczyt przez monitor nie inicjalizuje ani nie naprawia baz.

| Plik względem katalogu stanu | 0.18.1 | 0.19.0 | 1.0 |
|---|---:|---:|---:|
| `projects/<klucz>/schedule.sqlite` | 0 | 0 | 1 |
| `projects/<klucz>/mail.sqlite` | 0 | 0 | 1 |
| `projects/<klucz>/memory.sqlite` | 1 | 1 | 1 |
| `service/state.sqlite` | 1 | 1 | 1 |
| `models/<model>/words.db` (odtwarzalny słownik) | 0 | 0 | 1 |
| `requests/requests.sqlite` | brak | brak | 1 |

### Szablony, konfiguracja i adaptery

- `~/.config/parley/teams/<nazwa>.json` to tablica profili. Zapis przez
  update.save_template nie nadpisuje istniejącego pliku. Zachowuje relacje,
  wybór CLI, model, effort, persistent i opcjonalną grupę.
  Ładowanie przez spawn.template tworzy bezczynne role, ignoruje zadania
  i include_diff. Akceptuj dawne `cli` jako backend i `antigravity` jako agy.
  Pomijaj każdą wartość dawnego `permissions`.
- `~/.config/parley/adapters.json` mapuje nazwę na bezwzględne command,
  opcjonalne args, write_args, models i efforts. Zachowaj podstawienia
  `{model}`, `{effort}`, środowisko PARLEY_MODEL i PARLEY_EFFORT, stdin
  z treścią zadania, stdout z odpowiedzią i oddzielny stderr. Brak write_args
  wyłącza edycję. Obiekty `{"parley":1,"confirm":"…"}` i odpowiedzi z send
  lub spawn zachowują dotychczasowe sprawdzanie uprawnień, relacji i kolejki.
- Zachowaj dokładny model wznowionej natywnej sesji. Skrót w dawnym profilu
  rozwijaj tylko przy jednoznacznym potwierdzeniu w katalogu. Gdy wymagany
  wybór jest niepełny, zatrzymaj start danej pracy do update. Własne pliki
  konfiguracji dostawców pozostają pod kontrolą użytkownika.

### Harmonogram i usługa

`schedule add INTERWAŁ CLI MODEL [EFFORT] ZADANIE`, `list`, `result ID`,
`remove ID`, `start`, `run`, `stop`. Dodatnie interwały m/h/d od dodania
i końca poprzedniej próby. list wypisuje JSONL z id, every_ms, next_ms,
task i status. Zachowaj zadanie, termin i wynik. Podczas nowej próby lub
po braku odpowiedzi zachowaj ostatnią udaną odpowiedź w previous. Zatrzymanie
to interrupted. Starsze zadanie bez wymaganego wyboru pozostaje czytelne,
próba wykonania kończy się przed startem CLI z opisem brakujących danych.
Harmonogram pozostaje tylko do odczytu.

`service run [--idle-seconds N]`, `install`, `uninstall`, `status [ID]`,
`history`, `submit PROJEKT ZADANIE KLUCZ`, `result ID`, `cancel ID`,
`mcp [--submit]`, `wait --id ID --json [--cursor N] [--timeout S]`.
Zachowaj --dry-run dla obsługiwanych operacji instalacyjnych.
`service/policy.json` to prywatna mapa projektów z kanonicznym path,
opcjonalnym observe i tasks. Zadanie określa agents tylko do odczytu lub
koordynatora z jawnym write i prompt. Domyślnie brak dostępu MCP.
`parley_service` udostępnia status i events według mcp=read lub submit.
Nowe zlecenie wymaga mcp=submit i --submit. Wynik i anulowanie pozostają
lokalne. Zarządca zespołu nie otrzymuje narzędzia wyników usługi ani harmonogramu.

Idempotencja obejmuje trójkę projekt, zadanie i klucz przy tej samej
specyfikacji. Ponowienie starego zgłoszenia zwraca ten sam ID, konflikt
specyfikacji wymaga odrzucenia. Nigdy nie odtwarzaj porzuconej próby w ciemno.
Stan `needs_decision` i zapisane pytanie pozostają po restarcie.
`parley service result ID` pokazuje pytanie lub przyczynę odmowy
(`denied`). Gdy we wcześniejszym zapisie brakuje treści, dostępny wynik
zawiera wyjaśnienie w polu `error` zamiast `null`. W obserwowanym czacie
dwie równoczesne, identyczne prośby o zgodę bez `tool_use_id` mogą
pojawić się w usłudze jako jedna.
Odczyt `wait` działa bez demona. Strona do 100 events po seq większym niż
cursor, status, cursor i terminal. Kursor dotyczy danego strumienia, 0 to
początek. Koniec zadania nie zamyka strumienia zespołu.

### Pamięć i powiązania

`memory enable [--local-only|--share-local|--share] [--semantic|--no-semantic]`,
`disable`, `status`, `recent`, `search`, `read`, `context`, `index`,
`forget`, `clear --yes`, `link KATALOG` i `unlink KLUCZ`. Zachowaj
`projects/<klucz>/memory.json`, tryb udostępniania, zapisane tury, przypisanie
do zespołów, numery i źródła. Brak pliku stosuje domyślne ustawienia,
uszkodzona polityka nie włącza udostępniania. Prywatne sesje nie uczestniczą
w pamięci projektu, poczcie ani zgłoszeniach. Pamięć może działać bez modelu
semantycznego. Link pamięci jest jednokierunkowy, uwzględnia polityki obu
stron. Zachowaj prefiks `klucz:id` również w read i context.

Każde [zgłoszenie](events.md) wymaga
bezpośredniego polecenia użytkownika w czacie. Pierwsza wysyłka tworzy
połączenie dwustronne i zwraca `linked: true` oraz nazwę odbiorcy.
Każdy wynik `request_send` ma pole `active`. Mówi ono tylko, czy w projekcie
odbiorcy działa zwykła sesja.
Niezablokowane projekty mogą od razu podjąć pracę. W `request_list`
pole `projects` zachowuje znaczenie połączonych projektów, a `available`
zawiera pozostałe znane projekty. Oba pola mają wpisy z `name`, `key`
i `active` oraz wspólne [stronicowanie](events.md).
`parley requests list` pokazuje też stan połączeń. Dla połączeń pole
`available` w CLI określa, czy udało się potwierdzić katalog. Gdy katalogu
już nie ma, wpis z kluczem pozostaje dostępny do rozłączenia przez `unlink`.
Pełne ścieżki są dostępne tylko w terminalu użytkownika.

Baza zgłoszeń zachowuje `user_version=1`, identyfikatory i dane 1.0.x.
Tabele `blocks`, `blocked_projects` i `link_paths` oraz wyzwalacze
powstają w transakcji przy pierwszym nowym połączeniu lub zmianie
ustawień z terminala. Sam odczyt nie zmienia schematu.
Wyzwalacz blokuje także próbę dodania zakazanego połączenia przez 1.0.1.
`parley requests unlink KLUCZ` blokuje parę do jawnego `link KATALOG`.
`parley requests block KLUCZ` blokuje cały projekt do `unblock KLUCZ`.
`block` i `unblock` przyjmują też ścieżkę istniejącego katalogu. Dla
katalogu o nazwie wyglądającej jak klucz użyj ścieżki z prefiksem `./`.
`unlink` i `block` wycofują dostawy bez wznawiania dawnych spraw.
Stare zgłoszenia bez bieżącego połączenia chronią przed automatycznym
połączeniem po aktualizacji. W 1.0.1 rozłączenie pary bez zgłoszeń
nie pozostawiało śladu.

Stare połączenia zachowują adresy i dostęp do spraw. W 1.0.x zapisano
tylko nazwę i klucz. Parley sprawdza katalogi znane ze zwykłych sesji
oraz katalog o zapisanej nazwie w bieżącym katalogu i na kolejnych
poziomach nadrzędnych. Jeśli nie da się potwierdzić ścieżki, przed
wysyłką uruchom Parley w docelowym katalogu bez `--private` albo powtórz
ręczne `link`. Nowe zwykłe sesje zapisują ścieżkę lokalnie
w `request-projects/<klucz>`. Przy automatycznym wyszukiwaniu Parley
pomija sam katalog domowy, `/`, drzewa katalogów tymczasowych oraz katalogi
stanu i konfiguracji Parley, Codexa i Claude Code.

## Kontrola przed wydaniem

Uruchom `CARGO_TARGET_DIR=target/kontrakt cargo test --locked --test compat`
z dostępnym sqlite3 i FTS5. [Pochodzenie wzorców](../tests/fixtures/README.md)
opisuje oba tagi. Testy czytają kopie, nie wymagają kont. Zachowaj te wzorce
przy dodawaniu kolejnych wersji. W testach migracji sprawdź też nowsze
user_version dla każdej bazy, odmowę bez modyfikacji pliku, dwukrotne otwarcie
po migracji i stabilność kluczy na obu platformach. Odbiór 1.0 obejmuje
również czystą instalację i aktualizację na prywatnej kopii rzeczywistych
danych poza repozytorium.
