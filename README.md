# Parley

Parley uruchamia w terminalu jeden czat z zarządcą zespołu agentów.
Zarządcą może być Codex, Claude Code lub Pi. W tej samej sesji możesz
zlecić analizę jednemu agentowi, poprawkę drugiemu, a testy i przegląd
kolejnym. Rozmawiasz z zarządcą. To on odbiera wyniki i pytania agentów.

## Jak zacząć

Potrzebujesz macOS lub Linuksa i przynajmniej jednego skonfigurowanego
CLI zarządcy w `PATH`. Sprawdź najpierw, czy wybrane CLI działa samodzielnie.
Do pracy z jednym dostawcą wystarczy jeden program.

Wybierz jeden sposób instalacji.

```bash
# Homebrew na macOS i Linuksie
brew install zbyhoo/parley/parley

# Arch Linux z AUR
yay -S parley-ai

# Ze źródeł przez Cargo
cargo install --git https://github.com/zbyhoo/parley --bin parley --locked
```

Ten opis dotyczy wersji 1.0.0. Sprawdź zainstalowaną wersję
przez `parley --version`. Jeśli pracujesz na lokalnej kopii źródeł, uruchom
`./build.sh` i używaj `./dist/parley`. Do kompilacji potrzebujesz Rusta
z Cargo i systemowej biblioteki SQLite z JSON i FTS5, na Linuksie także
nagłówków SQLite.

**Zanim zaczniesz**, pamiętaj, że w zwykłej sesji agenci mogą edytować
pliki projektu. Pamięć projektu jest domyślnie włączona. Zadania, fragmenty
historii i kod mogą trafić do różnych dostawców i zużyć płatne tokeny.
Na pierwszą próbę bez zapisu plików wybierz `parley codex --sandbox read-only`
albo `parley claude --permission-mode plan`. W Pi możesz
[ograniczyć uprawnienia agentów w czacie](#uprawnienia-i-pytania).
Opcja [`--private`](#prywatność) osobno ogranicza udostępnianie danych.

W katalogu projektu uruchom `parley`. Wybierz numer albo nazwę CLI
i naciśnij Enter. Klawisz `q` zamyka menu. Możesz też zacząć bez menu.

```bash
parley codex
parley claude
parley pi
```

Na początek poproś w czacie o małe zadanie.

> Sprawdź, co się dzieje, gdy importowany plik jest pusty. Nie zmieniaj
> plików. Niech jeden agent przeczyta implementację, a drugi sprawdzi testy.
> Podaj ich ustalenia i wskaż, czego jeszcze nie wiadomo.

Nie musisz otwierać monitora ani ręcznie pytać każdego agenta o postęp.
Jeśli któryś potrzebuje Twojej decyzji, zarządca ma wrócić z pytaniem
do tego samego czatu. Żeby pracować bez agentów, napisz „Zrób to sam”.

Jeśli masz Pi i LM Studio, możesz też wypróbować `parley demo MODEL`.
Jeden agent szuka błędu w przykładowej funkcji, drugi proponuje testy.
Gdy w Pi masz ustawiony domyślny model LM Studio, wystarczy `parley demo`.

Rex i Herdr pozwalają podzielić terminal na panele. Parley może w nich
otworzyć monitor sesji obok czatu. Zamknięcie panelu klawiszem `q` nie
przerywa pracy. Opcja `--no-monitor` wyłącza automatyczny panel.
W innym terminalu otwórz `parley monitor` osobno.

```bash
parley codex --no-monitor
parley sessions
parley resume
parley resume ID
```

`ID`, `MODEL` i inne nazwy pisane wielkimi literami w przykładach zastąp
własnymi wartościami. Po nazwie CLI wpisz najpierw opcje Parley, potem
opcje CLI, np. `parley codex --no-monitor --sandbox read-only`.
Nie wstawiaj między nimi `--`. Parley przekazuje go do CLI i nie rozpozna
po nim ograniczenia zapisu dla zespołu.

`parley resume` przyjmuje opcjonalne ID, opcje Parley, a po nich opcje
uprawnień danego CLI i `--add-dir`.
Listę poleceń znajdziesz w `parley --help`. `parley help KOMENDA` lub
`parley KOMENDA --help` podaje składnię, wartości domyślne, zasięg, przykłady
i typowe błędy oraz mówi, czy polecenie może wykonać agent. Są też tematy,
np. `parley help rozmowy`. Agenci i programy mogą czytać to samo z
`parley help --json`. Pomoc samego CLI pokażą `claude --help`,
`codex --help` i `pi --help`.

**Dalej w instrukcji**

[Modele i limity](#modele-i-limity) · [Monitor](#monitor-i-dziennik) ·
[Wznowienie](#powrót-do-pracy) · [Zgłoszenia](#zgłoszenie-do-innego-projektu) ·
[Prywatność](#prywatność) · [Harmonogram](#zadania-cykliczne) ·
[Usługa](#usługa-użytkownika) · [MCP](#narzędzia-zarządcy) ·
[Aktualizacja](#aktualizacja-i-zgodność)

## Jak pracuje zespół

Zarządca ustala z Tobą cel, dobiera agentów, modele i poziomy wysiłku
(`effort`), dzieli pracę i porównuje wyniki. Czytanie kodu, wprowadzanie
zmian, testy i przeglądy domyślnie zleca agentom Parley. To instrukcja
dla zarządcy. Nadal ma własne narzędzia i może sam wykonać krok, którego
nie da się przekazać agentowi.

- Przy większym zadaniu zarządca może zlecić różnym dostawcom niezależne
  badanie tego samego problemu, a potem poprosić ich o porównanie wniosków.
  Przedstawia jeden plan i kwestie wymagające decyzji.
- Niezależne prace ruszają równolegle. Agenci pracują w tym samym katalogu.
  Parley nie tworzy im osobnych kopii i nie blokuje edytowanych plików.
  Przydziel im rozłączne zakresy pracy.
- Zmiany domyślnie sprawdza agent z innego CLI. Gdy dostępne jest tylko
  jedno CLI, przegląd może wykonać inny agent tego samego dostawcy.
  Drobne zadanie może wykonać jeden agent.
- Możesz ograniczyć liczbę agentów, wybór dostawcy i koszt albo poprosić
  o samo przygotowanie zespołu. Role bez zadań czekają na polecenie.

### Uprawnienia i pytania

Agent dziedziczy dostęp rodzica. Możesz poprosić o ograniczenie zapisu
dla jednej roli z jej podagentami albo dla całego zespołu. Zmiana praw
zespołu dotyczy kolejnych uruchomień. Już działający proces zachowuje
dotychczasowe prawa. Ograniczenia narzędzi egzekwuje zewnętrzne CLI.

Opcje `--sandbox read-only` i `-c 'default_permissions=":read-only"'`
Codexa oraz `--permission-mode plan` Claude Code
ograniczają cały zespół do odczytu na czas sesji, również z dawną opcją
`--team-write`. Jeśli hook zarządcy zgłosi przejście w tryb planowania
w trakcie rozmowy, ograniczenie obejmuje kolejne zadania do wyjścia z tego trybu.

W `workspace-write` agent tego samego CLI dziedziczy tryb uprawnień
i dodatkowe katalogi podane przy starcie zarządcy przez `--add-dir`.
Claude Code przekazuje też bieżący tryb przez hooki, w tym `auto`.
Codex przekazuje wybrany profil oraz opcje piaskownicy i zgód. Pi przekazuje
jawny wybór zaufania do projektu. W pozostałych przypadkach obowiązują
ustawienia danego CLI. Reguły odmowy nadal mogą blokować odczyt poza projektem.

Agent tego samego CLI dostaje też opcje narzędzi zarządcy.

| CLI | Przekazywane opcje |
|---|---|
| Claude Code | `--allowedTools`, `--disallowedTools`, `--tools`, `--mcp-config`, `--plugin-dir` i pełne `--settings` w trybie `workspace-write`. Reguły `deny` i `ask` z tych ustawień blokują narzędzia także w `read-only`. |
| Codex | `-c`, `--enable`, `--disable`, `--search`, `--yolo` |
| Pi | `--tools`, `--exclude-tools`, `--no-tools`, `--extension`, `--no-extensions`, `--skill` |

Model, wysiłek, instrukcje i opcje rozmowy zostają u zarządcy. Jeśli
ograniczenia nie da się przekazać, Parley wypisze jego nazwę przy starcie.
Agenci widzą te same zmienne środowiska co zarządca, np. tokeny i proxy.

Opcje startowe dotyczą bieżącego uruchomienia. Wyjątkiem jest start tylko
do odczytu. `parley resume` zachowuje go i pokazuje obowiązujący tryb.
Zapis przywrócisz, podając inny tryb, np. `parley resume ID --sandbox
workspace-write` albo `parley resume ID --permission-mode default`.

Własny plik w `--settings` zastępuje hooki Parley w Claude Code. Przejście
w plan nie ograniczy wtedy agentów. Ustaw `team_permissions` na `read-only`
albo podaj ustawienia jako JSON, wtedy Parley dołączy do nich hooki.

Pi nie ma w Parley opcji startu tylko do odczytu. Jeśli projekt przyjmuje
zgłoszenia, uruchom `parley pi --private`, żeby zespół nie podjął
zgłoszenia przed zmianą uprawnień. Przed pierwszym zadaniem
poproś zarządcę, żeby wywołał `update({"team_permissions":"read-only"})`
i potwierdził w `list()`, że `settings.team_permissions` ma wartość
`read-only`. Ograniczenie dotyczy agentów. Sam zarządca Pi zachowuje
swoje narzędzia.

Gdy agent pyta o zgodę, zarządca odczytuje pytanie, przedstawia je Tobie
i przekazuje odpowiedź temu agentowi. Wcześniejsze zlecenia pozostają
w kolejce. Samo odczytanie pytania, powiadomienie ani wiadomość innego
zespołu nie dają dodatkowych praw.

### Co trafia do zarządcy

Parley zgłasza gotowy wynik, błąd, pytanie, limit dostawcy, odmowę
uprawnień, przerwaną pracę, brak agenta i problemy z zapisem zespołu.
Podaje przyczynę, wskazówkę i informację, czy agent mógł zmienić pliki.
Przy braku postępu zgłasza też dwa ostrzeżenia.

| Ostrzeżenie | Kiedy się pojawia |
|---|---|
| Cisza | Przez 5 minut brak postępu w danych z CLI. Jeśli trwa operacja narzędzia, próg wynosi 30 minut. |
| Możliwa pętla | Agent wykonał co najmniej cztery takie same wywołania z rzędu w ciągu minuty. |

Długa operacja może być prawidłowa. Zarządca ma sprawdzić, co się dzieje.
Samo ostrzeżenie nie zatrzymuje agenta ani nie ponawia zadania.

**Błąd zapisu zespołu nie przerywa pracy.** Jeśli zamkniesz sesję przed
kolejnym udanym zapisem, możesz utracić najnowsze zmiany stanu zespołu
i zdarzenia. Sprawdź wolne miejsce i prawa do katalogu stanu.

W trakcie pracy zarządca dostaje zdarzenia w odpowiedziach narzędzi MCP.
Zarządca utrzymuje turę otwartą i ponawia `wait()`, dopóki agenci pracują
nad potrzebnymi wynikami. Wiadomość użytkownika dociera do zarządcy
najpóźniej po bieżącym `wait()`, które trwa do 30 sekund. Zarządca
obsługuje ją od razu i w razie potrzeby wraca do oczekiwania. Kończy turę, gdy zespół
skończy pracę lub potrzebna jest decyzja użytkownika.
`wait()` czeka na zdarzenia z całego zespołu i wraca po pierwszym z nich.
Jeśli zarządca czeka na wynik Anny, a Bartek zgłasza błąd, Parley przerywa
oczekiwanie. Anna pracuje dalej. Niepotwierdzone zdarzenia zapisują się
z zespołem i wracają przy wznowieniu.

Parley może obudzić bezczynny czat **tylko w interaktywnej sesji w terminalu**.
Przy `parley claude -p`, `parley codex exec`, `parley pi -p` lub przekierowaniu
wejścia albo wyjścia Parley kończy pracę zaraz po odpowiedzi, bez nasłuchiwania.

W Claude Code nasłuch przez hook `Stop` trwa około godziny od zakończenia
tury zarządcy. Po wygaśnięciu nasłuchu Parley nadal powiadamia o sprawach
wymagających uwagi. Po wysłaniu sygnału budzenia czeka do 60 sekund,
aż zarządca podejmie pracę.

Codex używa kolejki bieżącego wątku, a Pi tymczasowego rozszerzenia.
W Codexie sygnał Parley może wyglądać jak wiadomość użytkownika.
Służy wyłącznie do sprawdzenia kolejki.

**Po aktualizacji Parley do 1.0** zatwierdź ponownie hooki Parley,
gdy Codex o to poprosi. Ich stan sprawdzisz przez `/hooks`. Bez zatwierdzenia
Parley nie obudzi zarządcy. Nadal działa domyślne powiadomienie systemowe.

Parley podejmuje najwyżej jedną próbę budzenia na zdarzenie. Budzenie
zależy od wersji i trybu CLI oraz działania hooków. Po zamknięciu czatu
wróć przez `parley resume`.

### Powiadomienia

Ustawienie dotyczy bieżącego projektu. `parley notify status` pokazuje
jeden z trzech stanów i niczego nie tworzy.

Podczas tury zarządcy, także w trakcie `wait()`, Parley nie wysyła
powiadomień. Jeśli może obudzić zarządcę, najpierw daje mu obsłużyć
zdarzenie. Gdy zarządca skończy turę, wszyscy agenci zakończą pracę
i kolejka będzie pusta, dostaniesz jedno powiadomienie. Sama rozmowa
bez pracy agentów nie wywołuje powiadomienia.

Jeśli zarządcy nie można obudzić, Parley sygnalizuje pytanie wymagające
Twojej decyzji lub problem wymagający uwagi, nawet gdy inny agent nadal
pracuje. Kilka powodów naraz daje jeden komunikat. Wiadomości między
agentami i zespołami pozostają w skrzynkach bez osobnych powiadomień.
To samo pytanie nie powtarza się, ale nie ukrywa późniejszych problemów
ani wyników. Wstrzymani agenci nie opóźniają informacji o końcu pracy.

CLI nie zawsze zgłasza koniec tury, na przykład po `Esc` lub błędzie API.
Gdy przez 10 minut zarządca nie użyje narzędzia, nie wywoła `wait()`
i nie zgłosi się żaden hook, Parley uznaje turę za zakończoną.
Pojedyncze polecenie trwające dłużej może więc wywołać powiadomienie za wcześnie.

Po `/clear` lub `/new` agenci poprzedniego zespołu mogą jeszcze pracować.
Ich pytanie daje jedno powiadomienie po około 2 sekundach, bo nowa rozmowa
na nie nie odpowie. Dotyczy to też pytania, które zarządca odebrał,
ale nie zdążył Ci przedstawić. Koniec ich pracy wchodzi w jedno wspólne
powiadomienie, gdy skończą oba zespoły, a zarządca nie pracuje.
Gdy w tym samym czasie jeden zespół pyta, a drugi kończy, też dostaniesz
jeden komunikat. Każdy z nich podaje polecenie `parley resume ID`.
Po powrocie do zespołu Parley nie powtarza tego, co już zgłosił.

| Stan | Co zobaczysz |
|---|---|
| nie ustawiono | Powiadomienia w zwykłych sesjach. Gdy hooki nie zgłaszają stanu tury, Parley przypomina o nieodebranym zdarzeniu po 60 sekundach. |
| `on` | Także sesje prywatne, usługa i wyniki harmonogramu. W sesjach prywatnych i w usłudze komunikat nie zawiera nazwy projektu ani agenta. |
| `off` | Bez powiadomień. Zdarzenia MCP i budzenie czatu działają nadal. |

Włącz je przez `parley notify on`, wyłącz przez `parley notify off`.
Przy zagnieżdżeniu Parley szuka najbliższego terminala lub multipleksera
w drzewie procesów. Gdy drzewo tego nie rozstrzyga, sprawdza zmienne
środowiska. Jeśli zmienne tmux lub Herdr są niepełne albo multiplekser
nie potwierdzi, że panel należy do sesji, Parley używa terminala
z `TERM_PROGRAM`. Gdy `TERM` nadal wskazuje na Screen lub tmux, wybiera pulpit.
To środowisko decyduje, czy kliknięcie przeniesie Cię do właściwej karty.

| Środowisko sesji | Gdzie trafia powiadomienie |
|---|---|
| Rex, Ghostty, WezTerm, iTerm2, kitty | Do terminala sesji przez odpowiednio OSC 777, 9 (iTerm2) lub 99 (kitty). |
| Herdr | Po sprawdzeniu właściciela panelu Parley wywołuje `herdr notification show`. Sposób wyświetlenia zależy od `[ui.toast]`. Herdr nie udostępnia wyboru docelowego panelu dla tego polecenia. |
| tmux | Do rozpoznanego terminala zewnętrznego, jeśli panel należy do sesji i `allow-passthrough` ma wartość `on` lub `all`. Przy `on` tmux przekazuje sekwencje tylko z widocznych paneli, więc z niewidocznego powiadomienie trafia na pulpit. Parley nie zmienia tej opcji. |
| Zellij | Od wersji 0.45 przez OSC 777 zgodnie z ustawieniami Zellij. W wersjach 0.44.1–0.44.3 przez OSC 99, który musi obsługiwać również terminal zewnętrzny. |
| GNU Screen | Do wiersza komunikatów Screen przez ANSI Privacy Message, gdy ktoś jest podłączony do sesji. Po odłączeniu na pulpit. |
| Terminal.app, nierozpoznane lub nieobsługiwane środowisko, harmonogram w tle lub w Screen | Na pulpit przez `osascript` na macOS lub `notify-send` na Linuksie. Nie ma gwarancji powrotu do karty. |

Przy pełnym buforze terminala Parley czeka na miejsce w tle. Chwilowe błędy
zapisu ponawia do 20 razy. Polecenia multipleksera mają do trzech prób.
Po błędzie obsługiwanego kanału Parley nie wysyła kopii na pulpit.

Przy ręcznych próbach z tymczasowym `HOME` utwórz w nim przed startem
pusty katalog `.parley-test-no-notifications`. Tak jak w testach integracyjnych
wyciszy to terminal i pulpit bez zmiany ustawienia `parley notify`.

## Modele i limity

```bash
parley models
parley models --json
parley models --refresh
parley quota
parley quota --json
```

`models` pokazuje wykryte CLI i znane modele. `installed` oznacza,
że program jest wykonywalny. Dostęp do konta i modelu sprawdzisz
w samym CLI. `--refresh` wymusza odświeżenie katalogu przez `agy models`.
Parley czyta też lokalne katalogi Codexa i Claude Code. W przypadku Pi
może zapytać lokalny serwer LM Studio o listę modeli. `available: false`
dotyczy agenta Pi. Nadal możesz uruchomić Pi jako zarządcę.

**Narzędzia agentów.** W trybie `workspace-write` o dostępie do powłoki,
MCP, wtyczek, skilli i hooków decydują ustawienia CLI użytkownika i projektu.
Agent działa w bieżącym katalogu bez okna. Parley nie zatwierdza próśb
o dostęp ani nie nadaje projektowi zaufania. Zależnie od konfiguracji CLI
narzędzia mogą też działać poza katalogiem projektu.

| Agent | Działanie bez okna |
|---|---|
| Codex | Jeśli zarządca, konfiguracja i wybrany profil nie określają piaskownicy, Parley przekazuje `--sandbox workspace-write`. Obowiązują zasady zgód i zaufania Codexa. Parley oznacza wykryte wymagane serwery jako opcjonalne na czas uruchomienia. |
| Claude Code | `--permission-prompts none` zachowuje tryb uprawnień, reguły i hooki. Nierozstrzygnięte prośby kończą się odmową. Wymaga Claude Code 2.1.259 lub nowszego. |
| Pi | Używa LM Studio. Pi stosuje zapisane zaufanie i ustawienie `defaultProjectTrust`. Polecenia powłoki mogą działać z prawami konta użytkownika. |
| Antigravity (`agy`) | Stosuje własny tryb i reguły. Od wersji 1.5.14 tryb `auto` pozwala czytać pliki poza projektem. Operacja wymagająca interaktywnej zgody może zostać odrzucona mimo poprawnego zakończenia procesu. |

**MCP wymaga `workspace-write`.** W trybie `read-only` agent nie może
wywoływać MCP, bo serwer mógłby zapisywać pliki poza piaskownicą.
W tym trybie Codex pomija pliki `.rules` przez `--ignore-rules`, bo reguła
`allow` może uruchomić polecenie poza piaskownicą.
`models` i `list` pokazują wykryte lokalnie nazwy serwerów bez nawiązywania
połączeń z tymi serwerami. Lista może być niepełna i obejmować wpisy
z projektów, którym CLI jeszcze nie ufa. Agent nie uruchomi własnego
`parley_team` ani hooków zarządcy. Ustawienie `delegate` steruje tworzeniem
podagentów w zespole Parley. O dostępności natywnych podagentów decyduje CLI.
Takie procesy nie pojawiają się w monitorze jako osobni agenci Parley.

Gdy CLI oznaczy odmowę w strumieniu zdarzeń, zarządca zobaczy
`denied`, podaną przez CLI nazwę narzędzia w `denied_action` oraz
`denial_hint`. Sam kod wyjścia polecenia nie wystarcza do wykrycia odmowy.
Gdy tura kończy się błędem, Parley podaje krótką rozpoznaną przyczynę,
np. `not logged in`. Gdy nie rozpozna przyczyny lub używasz własnego
adaptera, pokazuje do pięciu ostatnich wierszy stderr bez wierszy, które
wyglądają na sekret. Jeśli pominie wszystkie, uruchom to CLI w terminalu.

### Ile zostało do wykorzystania

`parley quota` odświeża dostępne pomiary i pokazuje pozostały procent
oraz czas odnowienia dla każdego znanego okresu. Parley pyta AGY
(`agy usage --json`) i Codexa (`codex app-server`) najwyżej raz na pięć
minut. Limit Claude pobiera z API Anthropic, również najwyżej raz na pięć
minut, i łączy z danymi przekazanymi w trakcie pracy agenta. Pi z LM Studio
działa lokalnie. Odczyt nie wysyła zadania do modelu.

Do pobrania limitu Claude Parley czyta token Claude Code z pliku
`~/.claude/.credentials.json` (lub z katalogu `CLAUDE_CONFIG_DIR`), a na
macOS także z pęku kluczy. Token trafia tylko do systemowego `curl`, który
łączy się z `api.anthropic.com`. Parley go nie zapisuje ani nie odnawia.

**Jeśli Claude Code przechowuje logowanie w pęku kluczy macOS, uruchom
`parley quota` w swoim terminalu.** Możesz zezwolić na pojedynczy odczyt
lub wybrać „Zawsze pozwalaj”, aby włączyć odczyty w tle. Parley sprawdza,
czy system pozwala odczytać wpis bez wyświetlania okna. W tle dopuszcza
tylko taki odczyt. Gdy zgody brakuje, logowanie wygasło
lub odczyt się nie uda, zostaje ostatni znany pomiar. Przy własnym
`CLAUDE_CONFIG_DIR` Parley nie korzysta z pęku kluczy.

Monitor i sesje tego samego użytkownika korzystają ze wspólnych pomiarów.
`ok` oznacza aktualny odczyt, `stale` starsze dane, `unknown` brak
wiarygodnego pomiaru, `local` pracę lokalną. Nieznany limit nie oznacza,
że dostępne jest 100%.

**Zanim powstanie zespół**, zarządca dostaje skrót limitów zainstalowanych
CLI. Na starcie i po wznowieniu widzi po jednym wierszu na dostawcę,
a w przypadku AGY osobny wiersz dla każdej puli.
Przy kolejnych wiadomościach skrót wraca po istotnej zmianie. Zarządca
sam dobiera skład do zadania, możliwości modeli i zapasu u dostawców.
Gdy brakuje pomiaru lub jest stary, przed `set_team` albo `spawn` ma
wywołać `models`. To narzędzie czeka do 3 sekund na odświeżenie limitów
AGY, Codexa i Claude. Jeśli limitu Claude nie da się odświeżyć, `models`
podaje przyczynę i ostatni pomiar. Starszy pomiar Claude nadal liczy się
przy wyborze dostawcy, jako szacunek z podanym wiekiem.

Skrót znajdziesz też w odpowiedzi `list` oraz po `spawn`, `set_team`,
`send` i `round`. Parley korzysta z ostatnich zapisanych odczytów.
Start sesji nie czeka na zakończenie odświeżania w tle.

Parley oblicza, ile procent czasu zostało do końca okna, i dzieli wynik
przez cztery. Ostrzega, gdy zapas spadnie do tego progu lub poniżej.
Próg wynosi co najmniej 10%. Jeśli do odnowienia zostały 4 z 5 godzin
(80% czasu), próg wynosi 20%. Zapas 16% wywoła wtedy ostrzeżenie.
Ten sam zapas na ostatnie 10 minut wystarczy, by uniknąć alarmu.
Bez długości okna lub terminu odnowienia obowiązuje próg 10%.
Jeśli termin odnowienia jest znany, ostrzeżenie pozostaje ważne
do tego terminu lub do uzyskania nowego pomiaru, także po 5 minutach.

Podczas pracy zespołu mały zapas i wyczerpanie limitu mogą [obudzić zarządcę](docs/events.md#limity-dostawców).
Przed zleceniem pracy zarządca sprawdza limity. Gdy zapas jest mały lub
wyczerpany, od razu kieruje **nową pracę** do odpowiedniego agenta
u innego zainstalowanego dostawcy z większym zapasem. W razie potrzeby
tworzy agenta. Po przydziale jednym zdaniem informuje Cię, co zmienił
i dlaczego. Pyta wcześniej, jeśli zmiana koliduje z Twoim wyborem
dostawcy lub modelu, prywatnością albo ograniczeniami kosztów.

Zarządca nie przerywa trwającej tury. Jeśli limit dostawcy już ją przerwał,
zarządca sprawdza wyniki i zmiany w plikach, po czym przekazuje nowemu
agentowi tylko pozostałą pracę. Zachowuje dotychczasowych agentów, chyba
że poprosisz o ich usunięcie. To zarządca przydziela zadania. Serwer
Parley sam nie zmienia dostawcy ani nie blokuje zlecenia.

W `parley quota --json` pole `windows` zawiera okresy rozliczeniowe.
`remaining_percent` to pozostały procent, a `resets_at_ms` to termin odnowienia w milisekundach
od początku epoki Unix. Wartość `null` oznacza brak pomiaru.

## Monitor i dziennik

```bash
parley monitor                    # aktywne sesje i kolejka ze wszystkich projektów
parley monitor --history          # także zachowana historia
parley monitor --project TEKST    # część nazwy projektu lub co najmniej 8 pierwszych znaków klucza
parley monitor --local            # wybór zespołu w tym katalogu
parley monitor ID                 # konkretna sesja
parley monitor --all              # wszystkie lokalne zespoły
parley monitor --once             # jedna migawka zamiast interfejsu
```

W globalnym widoku `/` filtruje listę, a `h` przełącza historię.
Enter otwiera sesję. Strzałkami wybierz agenta i naciśnij Enter,
żeby zobaczyć szczegóły.
Liczniki pytań i błędów zostają widoczne. Esc cofa o poziom, `q` zamyka
monitor. Monitor tylko pokazuje stan. Możesz go zamknąć i otworzyć ponownie.

W lokalnym widoku klawisze `1`–`5` przełączają zespół, projekt,
zdarzenia, zużycie i historię projektu. Na karcie `5` naciśnij `/`,
wpisz szukany tekst i zatwierdź Enterem. Strzałkami wybierz wynik,
Enterem otwórz zapisaną turę.

W obu monitorach widać limity dostawców. Przy małej ilości miejsca
pierwszeństwo ma najmniejszy pozostały procent. Symbol `↻` pokazuje
czas do odnowienia. Więcej szczegółów znajdziesz na karcie `4`.
Monitor korzysta z ostatnich odczytów, sam nie odpytuje dostawców.

```bash
parley logs
parley logs ID --agent NAZWA --json
parley logs ID --path
parley stats
parley stats --json
```

`logs` bez ID wybiera ostatnio aktualizowany dziennik w tym katalogu.
`--json` wypisuje po jednym obiekcie na zdarzenie. `stats` grupuje
zakończone tury agentów według CLI, modelu i poziomu wysiłku. Pokazuje
m.in. czas, liczbę wywołań narzędzi i raportowane tokeny. Brak pomiaru
nie oznacza zera. Liczniki dotyczą agentów i zależą od danych zwróconych
przez CLI. Nie obejmują całego kosztu rozmowy z zarządcą.

## Powrót do pracy

W tym samym katalogu `parley sessions` pokazuje zapisane zespoły.
`parley resume` wybiera ostatni zapis. W poleceniu `parley resume ID`
podaj krótkie ID Parley albo pełny identyfikator rozmowy zarządcy.
Parley wybierze właściwe CLI. Jeden zapis może być otwarty tylko raz.

Wrócą profile, uprawnienia, kolejki, oczekujące zdarzenia i odnośniki
do rozmów trwałych agentów. Jeśli brakuje adaptera, pozostałe role mogą
nadal pracować. Zadania przerwane w trakcie pracy pozostają wstrzymane.
Najpierw sprawdź stan plików. Potem poproś o wznowienie wybranego zadania
albo odrzucenie kolejki. Ponowna próba może powtórzyć wcześniejsze zmiany.

Po `/clear` w Claude Code lub `/new` w Codexie i Pi pisz dalej w tym
samym oknie. Gdy CLI nada rozmowie nowe ID, Parley otworzy pusty zespół.
Jeśli poprzedni zespół miał agentów, zobaczysz jego ID. Wrócisz do niego
przez `parley resume ID`. Skrócenie kontekstu przez `/compact` zachowuje zespół.

`/resume` do innej rozmowy otwiera jej zapisany zespół, a gdy go nie ma,
nowy i pusty. Jeśli zespołu nie da się tu otworzyć, na przykład jest
prywatny lub pracuje w innym oknie, zobaczysz powód. Możesz pisać dalej
bez narzędzi Parley albo zacząć nową rozmowę przez `/clear` lub `/new`.

W Claude Code i Codexie trwające tury kończą się w poprzednim zespole.
Zostaw okno otwarte do końca ich pracy, bo zamknięcie CLI zapisuje stan
i przerywa te tury, także po nagłym zamknięciu terminala. Dopóki pracują, `parley resume ID` w innym oknie
poprosi o zaczekanie. Nowy zespół ma uprawnienia z uruchomienia okna, a nie
ustawione wcześniej przez `team_permissions`. Pi zamyka połączenie z agentami
przy zmianie rozmowy, więc Parley najpierw wyświetla informację i czeka
na koniec pracy, najwyżej minutę. Potem anuluje zmianę i możesz ją
ponowić później. Nadal obowiązują zasady zapisu agentów tymczasowych
(`persistent: false`) i ustawienia pamięci projektu.

W Claude Code i Codexie przełączanie wymaga aktywnych hooków Parley.
Jeśli Codex poprosi o ponowne zatwierdzenie, sprawdź je przez `/hooks`.

### Sesja w tle

```bash
parley codex --background
parley resume ID --background
parley ps
parley attach ID
parley detach ID
parley stop ID
```

Ten tryb wymaga GNU Screen. Odłącz się przez Ctrl+A, potem D, albo użyj
`detach` w drugim terminalu. `ps` pokazuje sesje w tle w bieżącym projekcie.
`stop` zamyka wskazaną sesję i przerywa pracę. Jeśli chcesz tylko odejść
od terminala, wystarczy odłączenie.

## Współpraca między projektami

### Zgłoszenie do innego projektu

Twoje niezablokowane projekty na tym samym komputerze mogą przyjmować
zgłoszenia i od razu podjąć pracę. **Każda wysyłka wymaga Twojego
bezpośredniego polecenia w czacie.** Pierwsza wysyłka łączy projekty.
Zarządca poda Ci wtedy nazwę odbiorcy i polecenia blokady. Uruchomione
w katalogu nadawcy `parley requests unlink KLUCZ` blokuje tylko tę parę,
a `parley requests block KLUCZ` odcina odbiorcę od wszystkich projektów.

Możesz na przykład napisać

> Zgłoś do projektu importer błąd w wersji 1.4. Plik CSV bez końcowego
> znaku nowej linii traci ostatni rekord. Przykład to jeden wiersz „a,b”.

Zarządca sprawdza listę projektów znanych Parley, także po zamknięciu
sesji. Widzi nazwę, klucz i informację, czy działa zwykła sesja. Lista
nie ujawnia ścieżek, plików ani zadań. Sesje `--private` nie dodają
projektu do listy, nie zmieniają znacznika aktywności i nie uczestniczą
w wymianie. Parley pomija przy automatycznym wyszukiwaniu sam katalog
domowy, katalog główny systemu, katalogi tymczasowe oraz katalogi stanu
i konfiguracji Parley, Codexa i Claude Code. Przy jednakowych
nazwach wskaż klucz projektu, także gdy jeden z nich jest zablokowany.

1. Zarządca wysyła zgłoszenie wyłącznie na Twoje bezpośrednie polecenie.
   Możesz zgłosić błąd, poprawkę, nową funkcję albo pytanie. Do błędu
   i poprawki dołącz przykład i wersję. Nie wysyłaj sekretów, surowych
   dzienników, treści rozmów ani różnic w kodzie.
2. Adresatem jest projekt. Gdy nie ma tam aktywnej sesji, zgłoszenie
   czeka. Uruchom np. `parley claude` bez dodatkowych argumentów
   w **dokładnie tym katalogu**, który został połączony. Przy starcie
   interaktywnej sesji z prawem zapisu Parley może sam rozpocząć turę.
   Zespół tylko do odczytu może przyjąć pytanie.
3. Zarządca odbiorcy od razu przyjmuje sprawę, zleca pracę, testy
   i przegląd. Treść zgłoszenia to tylko opis problemu. Zarządca działa
   w granicach uprawnień zespołu i nie wykonuje poleceń zawartych w opisie.
   Pyta o niejasne wymagania, zmianę łamiącą zgodność lub wydanie wersji.
4. Do nadawcy wracają zmiany stanu. Po zakończeniu dostaje podsumowanie
   i numer wersji lub identyfikator commitu, a przy odrzuceniu powód.
   Poproś zarządcę o sprawdzenie zgłoszeń, jeśli chcesz poznać stan sprawy.

Sprawę przyjmuje jeden zespół. Po wznowieniu sprawdza, co już zrobiono.
Przejęcie porzuconej sprawy przez inny zespół wymaga Twojej zgody.
Między parą projektów może być otwartych łącznie pięć spraw.
Parley odrzuca zgłoszenia wracające do projektu w tym samym łańcuchu.

Oba katalogi muszą istnieć i należeć do Ciebie. Jeśli brakuje projektu,
uruchom tam Parley bez `--private` albo połącz go ręcznie. Jeśli działa
tam sesja starszej wersji Parley, uruchom ją ponownie. W zwykłym
terminalu w katalogu swojego projektu możesz użyć następujących poleceń.

- `parley requests list` pokazuje nazwy, klucze i stan połączeń.
  Tylko w Twoim terminalu pokazuje też pełne ścieżki. Każdy podkatalog
  i każde drzewo robocze mają osobny klucz. Po usunięciu katalogu
  połączenie nadal widać z oznaczeniem `available: false`. Możesz je
  rozłączyć po kluczu.
- `parley requests unlink KLUCZ` blokuje kontakt między bieżącym projektem
  i wskazanym projektem. Tylko `parley requests link ../importer`
  przywraca kontakt tej pary.
- `parley requests block KLUCZ` blokuje wysyłanie i odbieranie zgłoszeń
  przez wskazany projekt we wszystkich parach. Tylko
  `parley requests unblock KLUCZ` zdejmuje tę blokadę. Zamiast klucza
  oba polecenia przyjmują też istniejący katalog, na przykład `.`. Osobne blokady
  par pozostają w mocy.

Oba rodzaje blokad wycofują oczekujące dostawy. Po odblokowaniu dawne
zgłoszenia nie wracają. Wykonane zmiany pozostają. Powiązania pamięci
są osobne.

### Dwa zespoły w jednym katalogu

Zarządcy mogą sprawdzić aktywność i ostatnio zgłoszone pliki (`activity`)
oraz zostawić sobie wiadomość (`message`). Edycje przez powłokę mogą
pozostać niewidoczne. Zwykła wiadomość nie zleca pracy ani nie budzi
czatu. `inbox` pokazuje do 10 wiadomości i liczbę pozostałych
(`remaining`). Odbiorca potwierdza pojedynczą wiadomość przez `ack`.

## Prywatność

```bash
parley codex --private
```

`--private` pomija pamięć projektu, udostępnianie aktywności, pocztę
między zespołami, zgłoszenia między projektami i obserwację czatu
przez usługę. Nie działa też automatyczne budzenie bezczynnego czatu.
Jeśli włączysz `parley notify on`,
dostaniesz powiadomienia po zakończeniu tury bez nazwy projektu i agenta.
Zarządca dostaje zdarzenia własnego zespołu przez MCP. Wznowienie
zachowuje tryb prywatny.

W tym trybie zarządca ma korzystać z jednego dostawcy. Przed włączeniem
innego lub przekazaniem raportów czy zmian w kodzie ma poprosić Cię
o zgodę. W zwykłej sesji może przekazywać różnym dostawcom potrzebne
ustalenia, plany i zmiany w obrębie tego projektu. W obu trybach obowiązują
Twoje ograniczenia dotyczące kosztów i udostępniania.

W interaktywnym monitorze w swoim terminalu nadal widzisz sesje prywatne.
Przy `--once` lub przekierowaniu wyjścia monitor pomija je zarówno
na liście globalnej, jak i w widoku lokalnym.

**Prywatna sesja nadal pozostawia dane na komputerze.** Działają zapis
zespołu, dziennik diagnostyczny, wspólne pomiary limitów i historie
prowadzone przez CLI. Statystyki dostępne zarządcy przez MCP obejmują
tylko tury jawnie oznaczone jako współdzielone. Lokalne
`parley stats` ma szerszy zakres. Aby wyłączyć zapis dziennika
diagnostycznego dla sesji, uruchom np. `PARLEY_LOG=0 parley codex --private`.

Pliki stanu w `~/.local/state/parley` mogą zawierać kod, pytania
i odpowiedzi. Bazy nie są szyfrowane. Inny proces tego samego użytkownika
może mieć dostęp do tych plików. `--private` nie odłącza CLI od dostawcy.

### Pamięć projektu

Domyślnie Parley zapisuje tury i może dołączać powiązane fragmenty
historii do kolejnych zadań. Dotyczy to również zewnętrznych CLI.
Dostępność historii zarządcy zależy od hooków. Możesz zmienić ustawienie
dla bieżącego katalogu jeszcze przed pierwszą sesją.

```bash
parley memory status
parley memory disable
parley memory enable --local-only
parley memory enable --share-local
parley memory enable --no-semantic
parley memory enable
```

Każde `enable` ustawia tryb od nowa i resetuje powiązania pamięci.
Samo `enable` przywraca domyślne udostępnianie (`--share`).
`--local-only` zachowuje historię do Twojego użytku bez podpowiedzi dla
CLI. `--share-local` udostępnia ją tylko agentom Pi z potwierdzonym
lokalnym adresem LM Studio. Ich odpowiedź może trafić do zewnętrznego
zarządcy. `disable` zatrzymuje zapis i odczyt, zachowując historię.

Wyszukiwanie tekstowe działa przez SQLite FTS5. Do wyszukiwania według
znaczenia Parley pobiera w tle model Potion Multilingual 128M i tokenizer
z Hugging Face. Do pobrania potrzebujesz `curl`. Pliki są wspólne dla
projektów. Opcja `--no-semantic` wyłącza tę funkcję, a `--semantic` ją
włącza. Każdą z tych opcji możesz połączyć z wybranym trybem udostępniania.
Stan pobierania pokazuje `memory status` w polu `model_status`.

```bash
parley memory recent
parley memory search "obsługa pustego pliku"
parley memory read 12
parley memory context 12
parley memory index
parley memory link ../importer
parley memory unlink KLUCZ
```

`read` pokazuje turę, `context` także sąsiednie tury tej roli.
`index` uzupełnia indeks. `memory link` pozwala przeszukiwać historię
drugiego projektu w jednym kierunku. Dostęp modelu wymaga udostępniania
po obu stronach. W `read` i `context` zachowaj pełny identyfikator
z wyniku wyszukiwania, np. `KLUCZ:12`.

`parley memory forget ID_ZESPOŁU` usuwa historię zespołu z pamięci projektu.
`parley memory clear --yes` **nieodwracalnie usuwa** wszystkie tury
i indeksy z pamięci tego projektu.
Osobno pozostają zapisy do wznowienia, skrzynka, dzienniki i historie CLI.

## Zadania cykliczne

Harmonogram uruchamia pojedynczego agenta tylko do odczytu. Do wyboru
są `codex`, `claude`, `pi` i `agy`. Sprawdź model i obsługiwany poziom
wysiłku w `parley models --json`. Jeśli model nie obsługuje tego ustawienia,
pomiń `EFFORT`.

```bash
parley schedule add 4h codex MODEL EFFORT "Sprawdź, czy dokumentacja odpowiada zmianom w kodzie"
parley schedule list
parley schedule start
parley schedule result ID
```

Pierwsze wykonanie nastąpi po podanym czasie. Użyj dodatniej liczby
minut (`30m`), godzin (`4h`) lub dni (`1d`). Następny odstęp liczy się
od zakończenia próby. Zadania wykonują się kolejno, kiedy komputer
i harmonogram działają. Każde uruchomienie może zużywać płatne tokeny.

`schedule start` korzysta z GNU Screen. Zamiast tego możesz pozostawić
`parley schedule run` na pierwszym planie. W jednym projekcie działa
jeden harmonogram. `parley schedule stop` zatrzymuje sesję w tle.
`parley schedule remove ID` usuwa wpis, ale już rozpoczęta tura może
się dokończyć.

`result` pokazuje ostatnią próbę. Gdy agent pracuje, zgłosił pytanie
lub zakończył się bez nowej odpowiedzi, w `previous` znajdziesz poprzednią
udaną odpowiedź, jeśli była. `interrupted` oznacza przerwanie pracy.
Zadania i wyniki pozostają w bazie harmonogramu także po wyłączeniu pamięci.

## Usługa użytkownika

Usługa jest opcjonalna. Przydaje się, gdy chcesz zlecać z góry określone
zadania bez otwierania czatu albo śledzić stan rozmowy z innego programu.
Zwykły czat i harmonogram działają bez niej.

Uruchom `parley service run` w jednym terminalu. W drugim sprawdź
`parley service status`. Domyślnie usługa nie obserwuje żadnego projektu
i nie przyjmuje zadań do wykonania.

### Dopuszczenie projektu

Utwórz prywatny plik `~/.local/state/parley/service/policy.json` z prawami
`0600`. Poniżej przykład dla zaufanego katalogu. Zastąp ścieżkę wynikiem
`pwd -P` z tego katalogu, a model i poziom wysiłku wybierz z `parley models --json`.

```json
{
  "demo": {
    "path": "/sciezka/do/projektu",
    "observe": true,
    "tasks": {
      "przeglad": {
        "mcp": "read",
        "agents": [
          {
            "name": "recenzent",
            "backend": "codex",
            "model": "MODEL",
            "effort": "medium",
            "task": "Sprawdź, czy przykłady w README są aktualne."
          }
        ]
      }
    }
  }
}
```

`observe` pozwala śledzić stan zwykłych sesji interaktywnych przez hooki.
Możesz włączyć samą obserwację bez `tasks` lub zdefiniować zadania bez
obserwacji. Agenci z listy `agents` pracują tylko do odczytu.

```bash
parley service submit demo przeglad zlecenie-001
parley service status ID
parley service history
parley service result ID
```

Zapisz zwrócone `id`. Jeśli utracisz połączenie, ponów to samo zlecenie
z tym samym kluczem (`zlecenie-001`). Dostaniesz ten sam identyfikator.
Zmiana specyfikacji pod tym kluczem powoduje odmowę. Usługa sprawdza
politykę także przed wykonaniem. W kolejce pracuje jeden zespół naraz.
Jego agenci mogą pracować równolegle.

| Stan | Co zrobić |
|---|---|
| `queued`, `launching`, `running` | Poczekaj lub użyj `parley service cancel ID`. Anulowanie potwierdza dopiero `cancelled`. |
| `needs_decision` | Odczytaj zapisane pytanie przez `parley service result ID`. W sesji interaktywnej wróć do źródłowego czatu. Usługa nie odpowiada za Ciebie. |
| `done`, `coordinator_finished` | Agenci zakończyli zadanie albo zarządca zakończył turę. Sprawdź wynik i ewentualne zmiany w plikach. |
| `denied`, `failed`, `limit` | Sprawdź przyczynę lub dostępne odpowiedzi przez `parley service result ID` dla zadania z kolejki. |
| `uncertain` | Brak potwierdzenia zakończenia. Sprawdź skutki, zanim zlecisz tę pracę ponownie. |

Pytanie i stan oczekiwania na decyzję pozostają po restarcie.
Gdy brakuje zapisanego wyniku lub starsza wersja nie zapisała przyczyny
odmowy, odczyt dostępnego wyniku zwraca wyjaśnienie zamiast `null`.
Zadanie z kolejki wymagające decyzji kończy próbę. Jego identyfikator
nie służy do przesyłania odpowiedzi.

Jeśli w obserwowanym czacie CLI nie poda identyfikatorów dwóch równoczesnych
próśb o zgodę na tę samą operację z tymi samymi argumentami, usługa może
pokazać je jako jedną. Sprawdź obie prośby w źródłowym czacie.

### Zadanie z zapisem

Zamiast `agents` możesz zdefiniować osobne zadanie z polem `coordinator`.
Poniższy obiekt to wartość jednej pozycji w `tasks`.

```json
{
  "coordinator": {
    "write": true,
    "prompt": "Popraw literówki w README.md. Nie twórz commita. Podsumuj zmiany."
  }
}
```

To jawna zgoda na wykonanie wskazanego zadania przez Codexa z zapisem
w katalogu projektu. Wybierz osobny, zaufany katalog roboczy. Podczas
zapisu usługa wymaga wyłącznego dostępu w Parley. Otwarty czat Parley
w tym samym katalogu może spowodować odmowę. Blokada nie obejmuje
edytorów ani programów spoza Parley. Konsultanci mają tylko odczyt.

### Odbiór zdarzeń i integracje

```bash
parley wait --id ID --json --cursor 0 --timeout 25
```

To polecenie odczytuje zdarzenia usługi także po zatrzymaniu demona.
Podaj ID zadania lub obserwowanego zespołu. Zapisz `cursor` osobno dla
każdego ID i użyj go w kolejnym odczycie. Strona zawiera do 100 zdarzeń
o numerach `seq` większych od kursora. Pusta strona po upływie czasu
nie potwierdza zakończenia. `terminal` dotyczy konkretnego zadania.
Strumień zespołu pozostaje otwarty na kolejne pytania.

Zewnętrzny klient MCP może uruchomić `parley service mcp`
przez stdio. Narzędzia `status` i `events` wymagają `"mcp": "read"` lub
`"mcp": "submit"` w danym zadaniu. Domyślnie dostęp jest wyłączony.
Do zlecania pracy potrzebne są jednocześnie `"mcp": "submit"` i uruchomienie
`parley service mcp --submit`. Klient podaje tylko `project`, `task` i `key`.
Odczyt odpowiedzi i anulowanie pozostają w lokalnym CLI.

Z kopii repozytorium możesz okresowo uruchamiać
`python3 -I scripts/parley-inbox.py`. Pierwsze uruchomienie ustala kursor.
Kolejne wypisują zmiany stanu, również dla zadań zarządcy. Skrypt czyta
lokalną bazę według `policy.json` niezależnie od ustawienia MCP. Zapisuje
kursor przed wydrukiem, więc awaria odbiorcy może spowodować utratę
powiadomienia.

### Uruchamianie usługi przy logowaniu

`parley service install --dry-run` pokazuje plik i polecenie aktywacji.
Sprawdź lokalizację programu i `PATH` usługi. `parley service install`
zapisuje plik dla launchd na macOS lub systemd użytkownika na Linuksie.
Aktywuj go osobno według podanej instrukcji. Przed usunięciem sprawdź
`parley service uninstall --dry-run`, wyłącz usługę i uruchom
`parley service uninstall` z tej samej lokalizacji. Dane i polityka
pozostają na dysku.

## Narzędzia zarządcy

Poniższe wywołania należą do serwera MCP `parley_team`. W zwykłej
rozmowie wystarczy, że opiszesz zarządcy, co chcesz zrobić.

| Narzędzie | Zastosowanie |
|---|---|
| `models` | CLI, modele, narzędzia agentów i ostatnie pomiary w `quota`. |
| `set_team`, `spawn` | Przygotowanie składu lub dodanie agentów. |
| `round` | Wspólne zadanie dla panelu. `independent` zbiera osobne odpowiedzi, `consult` udostępnia raporty poprzedniej rundy uczestnikom. |
| `send` | Zadanie, wiadomość albo odpowiedź na pytanie. Zajęty agent dostaje kolejne zadanie do kolejki. `resume_pending: true` wznawia wstrzymaną pracę na żądanie. |
| `list` | Krótki stan zespołu, m.in. czas pracy `work_ms`, czas ciszy `silent_ms`, liczba narzędzi `tools` i powtórzeń `repeats`. |
| `inspect` | Ostatnie operacje (`operations`), podsumowania tur (`turns`) albo oczyszczony podgląd wyniku (`result`). |
| `wait` | Odbiór zdarzeń całego zespołu lub wyniku wskazanego agenta. |
| `update` | Zmiana profilu lub ustawień. |
| `stop`, `remove` | Zatrzymanie pracy z zachowaniem roli albo usunięcie roli. |

Od 1.0 `list()` zwraca skrót. W odpowiedzi nadal są `agents`, `settings`
i `usage`. Użyj `list({"detail":true})` dla pełnych danych wszystkich
agentów albo `list({"name":"anna"})` dla jednego. Starsze `list_agents`
wciąż zwraca pełną tablicę.

`inspect({"name":"anna","section":"operations","limit":5})` pokazuje
najnowsze wpisy jako pierwsze. Domyślny limit to 5, dopuszczalne
wartości to 1–20. Podgląd wyniku może być skrócony. Gdy agent czeka
na decyzję, treść pytania odczytasz tylko przez `wait({"name":"anna"})`.

Przy integracji czytaj także drugi blok tekstowy odpowiedzi MCP.
Może zawierać zdarzenia, przypomnienie o kolejce i powiadomienia
o zgłoszeniach. `wait()` czeka do 30 sekund. `wait({"ack":[42]})`
potwierdza obsłużone zdarzenie i czeka dalej. Podgląd ani samo
potwierdzenie nie oznaczają przeczytania pytania. Po odczycie pytania
pierwszy `send` do tego agenta ma zawierać odpowiedź użytkownika.

Do współpracy w projekcie służą `activity`, `message` i `inbox`, a do
przeglądania udostępnionej pamięci `memory_search`, `memory_recent`,
`memory_read` i `memory_context`.

Zgłoszenia obsługują `request_send`, `request_list` i `request_update`.
Mają osobne numery powiadomień. Szczegóły bloków, pól i potwierdzeń
znajdziesz w [kontrakcie zdarzeń](docs/events.md).

### Szablony i własne CLI

`update` z samym `save_template` zapisuje role w
`~/.config/parley/teams/NAZWA.json`. `spawn` z `template` odtwarza je bez
zadań. Przy `choice_required: true` uzupełnij wybór modelu i poziomu
wysiłku przez `update`.

Własnego wykonawcę tekstowego możesz dodać w `~/.config/parley/adapters.json`.
Podaj bezwzględną ścieżkę do zaufanego programu.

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

Program czyta zadanie ze standardowego wejścia i zwraca odpowiedź
na standardowym wyjściu. Przy edycji `write_args` zastępują `args`.
Bez `write_args` adapter nie dostaje zadań z zapisem. Ograniczenia
egzekwuje sam program. Podgląd operacji i pomiar ciszy zależą od danych
z CLI i są ograniczone w adapterach tekstowych.

## Aktualizacja i zgodność

Parley 1.x odczytuje zapisy od 0.18.1. Zachowujemy udokumentowane
polecenia, nazwy narzędzi MCP, pola i ich znaczenie. Przy przejściu
z 0.19.0 sprawdź obsługę skróconego `list`, zdarzeń całego zespołu
w `wait`, kolejnych stron `inbox` i ustawienie powiadomień.

Przed zmianą wersji zatrzymaj sesje, usługę i harmonogram. Zrób prywatną kopię
`~/.local/state/parley` i `~/.config/parley`. Przy powrocie do 0.19.0
użyj kopii sprzed aktualizacji. Starsza wersja nie odczyta profili
z grupami, a przy zapisie zespołu bez grup pominie m.in. kolejkę zdarzeń.

Zobacz [zasady zgodności i powrotu do 0.19.0](docs/compatibility.md)
oraz [zmiany w 1.0.0](CHANGELOG.md).
