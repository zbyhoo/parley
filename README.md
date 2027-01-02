# Parley

Parley uruchamia w terminalu jeden czat z zarządcą zespołu agentów.
Zarządcą może być Codex, Claude Code, Grok Build lub Pi. W tej samej sesji możesz
zlecić analizę jednemu agentowi, poprawkę drugiemu, a testy i przegląd
kolejnym. Rozmawiasz z zarządcą. To on odbiera wyniki i pytania agentów.

## Jak zacząć

Potrzebujesz macOS lub Linuksa i przynajmniej jednego skonfigurowanego
CLI zarządcy w `PATH`. Sprawdź najpierw, czy wybrane CLI działa samodzielnie.
Do pracy z jednym dostawcą wystarczy jeden program.

**Następna główna wersja usuwa usługę, harmonogram i sesje w tle.**
Jeśli aktualizujesz Parley 1.x i z nich korzystasz, zacznij od
[przejścia z 1.x](docs/compatibility.md#przejście-z-1x-do-200).

Wybierz jeden sposób instalacji.

```bash
# Homebrew na macOS i Linuksie
brew install zbyhoo/parley/parley

# Arch Linux z AUR
yay -S parley-ai

# Ze źródeł przez Cargo
cargo install --git https://github.com/zbyhoo/parley --bin parley --locked
```

Ten opis dotyczy bieżącego kodu. Sprawdź zainstalowaną wersję
przez `parley --version`. Jeśli pracujesz na lokalnej kopii źródeł, uruchom
`./build.sh` i używaj `./dist/parley`. Do kompilacji potrzebujesz Rusta
z Cargo i systemowej biblioteki SQLite z JSON i FTS5, na Linuksie także
nagłówków SQLite.

**Zanim zaczniesz**, pamiętaj, że w zwykłej sesji agenci mogą edytować
pliki projektu. Pamięć projektu jest domyślnie włączona. Zadania, fragmenty
historii i kod mogą trafić do różnych dostawców i zużyć płatne tokeny.
Na pierwszą próbę bez zapisu plików wybierz `parley codex --sandbox read-only`
albo `parley pi --perm plan` (w trybie `plan` Claude Code powłoka zarządcy
i agenta Claude Code nadal może zapisywać pliki). Pi opisuje sekcja
[Uprawnienia i pytania](#uprawnienia-i-pytania).
Opcja [`--private`](#prywatność) osobno ogranicza udostępnianie danych.

W katalogu projektu uruchom `parley`. Wybierz numer albo nazwę CLI
i naciśnij Enter. Klawisz `q` zamyka menu. Możesz też zacząć bez menu.

```bash
parley codex
parley claude
parley grok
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

W Rex Parley dopisuje do nazwy karty liczbę pracujących agentów, np. `nazwa (⅄ 3)`.
Końcowy dopisek w formacie `(⅄ 3)` Parley zawsze traktuje jako swój licznik.
Zwykły nawias, np. w `projekt (2)`, pozostaje częścią nazwy.
Podczas zmiany nazwy możesz zostawić licznik w polu edycji. Po zakończeniu
pracy z `nowa (⅄ 3)` zostanie `nowa`. Jeśli usuniesz licznik, wróci przy
następnej aktualizacji. Jeśli zatwierdzisz nazwę z licznikiem już po zakończeniu
pracy, Parley poprawi ją przy następnej pracy agentów, zamknięciu lub starcie
sesji. W bezczynności nie odpytuje Rex.
Gdy kilka sesji pracuje na tej samej karcie, licznik dotyczy jednej z nich.
Parley pobiera tytuł terminala przy zmianie liczby agentów. Po pracy
przywraca ręczną nazwę lub tryb automatyczny.
Ręczna zmiana nazwy dokładnie w chwili zapisu może zostać nadpisana.
Aby wyłączyć oznaczenie, uruchom np. `PARLEY_REX_TAB=0 parley claude`.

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
`codex --help`, `grok --help` i `pi --help`.

**Dalej w instrukcji**

[Modele i limity](#modele-i-limity) · [Monitor](#monitor-i-dziennik) ·
[Wznowienie](#powrót-do-pracy) · [Zgłoszenia](#zgłoszenie-do-innego-projektu) ·
[Prywatność](#prywatność) · [MCP](#narzędzia-zarządcy) ·
[Aktualizacja](#aktualizacja-i-zgodność)

### Grok Build

Sprawdź `grok --version`. Parley obsługuje Grok Build 2.x z oznaczeniem
`[unified]`. Uruchom najpierw `grok` w katalogu projektu. Zaloguj się
i sprawdź, czy ufasz temu folderowi. Parley nie udziela zaufania za Ciebie.

- **Agent** wymaga wyboru `backend: grok` i `model: grok-4.7`. Pomiń pole
  `effort`. Parley sam odczyta katalog przed startem agenta. Możesz go też
  odświeżyć przez `parley models --refresh`.
- **Zarządcę** uruchom w terminalu przez `parley grok` lub wybierz `grok`
  w menu `parley`. Bez terminala, w trybie drukowania i przy podkomendach
  takich jak `parley grok models --help` działa samo CLI bez zespołu.
  Pomoc Parley znajdziesz pod `parley grok --help`.
  Zarządca zapisuje stan poza projektem, więc działa tylko przy wyłączonej
  piaskownicy Groka (`off` lub `disabled`). Jeśli projekt wymaga piaskownicy,
  wybierz innego zarządcę. Grok nadal może być agentem.
- **Opcje** Groka podaj jak w terminalu, np. `parley grok --agent NAZWA`.
  Gdy powtórzysz `--permission-mode` lub `--sandbox`, liczy się ostatnia
  wartość. Parley zatrzyma start i poda nazwę opcji, jeśli nie umie przekazać
  ograniczenia agentom. Nie przyjmuje też opcji, które zmieniają sesję lub
  katalog, np. `--resume`, `--continue` i `--worktree`. Do rozmowy wrócisz
  przez `parley resume ID`.
- **Ustawienia** zarządcy trafiają do osobnego profilu Parley. Zmiany
  w tym oknie nie wracają do oryginalnego `config.toml`. Trwałe zmiany
  wprowadzaj w oryginale. Jeśli Parley wykryje wpisany tam wprost token,
  także w nagłówku, adresie lub argumentach serwera MCP, zatrzyma start i poda
  nazwę ustawienia. Użyj odwołania do zmiennej środowiskowej, np. `${NAZWA}`.
  Wykrywanie nie rozpozna każdego zapisu, a profil zawiera kopię ustawień,
  więc nie wpisuj tam haseł wprost.
  Profil korzysta z osobistych sesji, serwerów MCP, wtyczek i hooków.
  Parley dodaje swój serwer i hooki. Instrukcje przekazuje przez MCP
  bez dopisywania `--rules`.
- **Budzenie** wymaga zgody Groka na uruchomienie polecenia w tle.
  Gdy budzenie jest dostępne, Parley ustawia `GROK_AUTO_WAKE=1` dla tego
  okna. Zarządca wraca do pracy po zakończonej turze i tylko wtedy, gdy czeka
  coś, czego jeszcze nie widział. Bez powłoki, po odmowie lub w sesji `--private` poproś w czacie
  o sprawdzenie wyników. W Groku `wait()` zwraca od razu to, co jest gotowe.
- **Tryb edycji** `acceptEdits` Grok może zgłosić jako zwykły `default`.
  Parley pamięta zgodę ze startu. Aby ją cofnąć, zamknij czat i użyj
  `parley resume ID --permission-mode default`. Gdy zmieni się profil
  piaskownicy agenta lub zestaw katalogów `--add-dir` zarządcy Grok, agent Grok
  rozpocznie nową rozmowę bez poprzedniego kontekstu.
- **Zapis** w trybie edycji działa u agenta Grok bez pytania w projekcie
  i w katalogach `--add-dir` zarządcy. W trybie `auto` o każdym zapisie
  decyduje ocena Groka. Zakazy i pliki chronione przez Groka,
  np. `.git/hooks`, nadal obowiązują. Pod Codexem w `workspace-write` agent
  Grok nie zapisze w katalogach `--add-dir`, bo blokuje to jego piaskownica
  `workspace`. Takie zadanie daj innemu agentowi.
- **Powłoka** w trybie edycji wykonuje bez pytania tylko polecenia, które Grok
  uznaje za odczyt, np. `git status`, oraz `mkdir` i `touch`. Pozostałe, np.
  testy i kompilacja, kończą się odmową. Dodaj dla nich regułę zgody
  przy starcie, np. `parley grok --allow 'Bash(cargo test *)'`, albo w sekcji
  `[permission]` pliku `config.toml` Groka. Możesz też przełączyć zarządcę
  w tryb `auto`.

Na próbę w pustym katalogu poproś zarządcę o agenta Grok, który odpowie
tylko „ALFA”, a potem o przypomnienie tego słowa przez tego samego agenta.
Sprawdź `parley quota` i pasek Groka w monitorze. W `parley grok --no-monitor`
zleć dłuższe zadanie i wyślij drugą wiadomość przed jego końcem. Sprawdź,
czy możesz pisać i czy wynik wraca sam. Przełącz rozmowę, wróć do pierwszej
i wyślij w niej wiadomość. Sprawdź, czy widzisz ten sam zespół. Zamknij czat
i wróć przez `parley resume ID` w tym samym katalogu i z tym samym `GROK_HOME`.

## Jak pracuje zespół

Zarządca ustala z Tobą cel, dobiera agentów, modele i poziomy wysiłku
(`effort`), dzieli pracę i porównuje wyniki. Czytanie kodu, wprowadzanie
zmian, testy i przeglądy domyślnie zleca agentom Parley. To instrukcja
dla zarządcy. Nadal ma własne narzędzia i może sam wykonać krok, którego
nie da się przekazać agentowi.

- Przy zadaniach wielowariantowych, niepewnych lub ryzykownych, gdy dostępne
  są co najmniej dwa CLI, zarządca może zlecić panelowi niezależne badanie tego
  samego problemu, a potem porównanie wniosków. Przedstawia jeden plan i kwestie
  wymagające decyzji. Przy małych lub niepodzielnych zadaniach nie dzieli pracy
  na zbędne fazy — wystarcza jeden agent i testy.
- Niezależne prace ruszają równolegle. Agenci pracują w tym samym katalogu.
  Parley nie tworzy im osobnych kopii i nie blokuje edytowanych plików.
  Przydziel im rozłączne zakresy pracy.
- Zmiany domyślnie sprawdza agent z innego CLI. Gdy dostępne jest tylko
  jedno CLI, przegląd może wykonać inny agent tego samego dostawcy.
  Złożone lub ryzykowne zadania i merytoryczne przeglądy dostają najmocniejszy
  odpowiedni model i poziom `high`, lekki przegląd niskiego ryzyka może użyć
  poziomu `medium`, a trywialne zmiany mogą pominąć przegląd.
- Nowe, osobne zadanie domyślnie dostaje nowego agenta (`spawn`) z czystym
  kontekstem i krótką nazwą od zadania (np. `poprawka-budzenia`), a nie od CLI,
  modelu ani dawnej roli; nie kolejkuje się niezwiązanych zadań na zajętym
  agencie. Gdy w zespole ktoś już pracuje lub ma zostać, panel również uruchamia
  się przez `spawn` z tym samym zadaniem zamiast `set_team`. Zarządca sprawdza
  katalog modeli (`models`) tylko wtedy, gdy lista lub limity są nieznane albo
  nieaktualne. Do istniejącego agenta (`send`) zarządca wraca tylko wtedy, gdy
  potrzebny jest jego kontekst (poprawki lub pytania do jego własnej pracy,
  dokończenie, ponowne sprawdzenie uwag). Zmiana modelu, `effort` lub roli
  przez `update` zachowuje rozmowę (nową sesję zaczyna `clear_memory: true`
  albo zmiana backendu). Po odebraniu wyniku zarządca sam usuwa (`remove`)
  niepotrzebnych agentów, których stworzył; `remove` domyślnie chroni agentów
  pracujących, z kolejką, wstrzymanych, czekających na dzieci, z pytaniem lub
  nieodebranym wynikiem (wyjątek: `force: true` na prośbę użytkownika). W zwykłej
  sesji (bez `--private`) przy włączonej pamięci projektu udane tury trwałych
  agentów pozostają w pamięci projektu.
- Możesz ograniczyć liczbę agentów, wybór dostawcy i koszt albo poprosić
  o samo przygotowanie zespołu. Role bez zadań czekają na polecenie.

### Uprawnienia i pytania

Każdy agent ma prawa zarządcy, także w innym CLI. Zarządca nie może ich
wybrać ani obniżyć dla jednej roli. Prawa zmieniasz tylko Ty, przełączając
tryb swojego CLI. Nowy tryb obowiązuje od następnej tury agenta. Działająca
tura zachowuje dotychczasowe prawa.

| Tryb zarządcy | Claude Code | Codex | Antigravity | Pi z `pi-permission-modes` | Grok Build |
|---|---|---|---|---|---|
| Tylko odczyt: `plan` w Claude Code, Codexie, Groku i Pi, `read-only` w Codexie | `plan` (z powłoką tylko pod Claude Code; pod Codexem, Grokiem i Pi bez powłoki, MCP i hooków) | piaskownica bez zapisu, pod Codexem bez sieci w powłoce | czytanie i sieć | tylko czytanie | `dontAsk`, piaskownica `read-only`, tylko odczyt |
| Zwykły z pytaniami | `manual` | pod Codexem `workspace-write`; pod Claude/Grok/Pi piaskownica `read-only` (bez `--add-dir`), zgody użytkownika | zwykły (`write_file(*)` na `ask`) | `default` | `default` lub własny `dontAsk` |
| Edycja bez pytania: `acceptEdits` w Claude Code i Groku, `workspace-write` w Codexie | `acceptEdits` | `workspace-write`, zgody użytkownika | `accept-edits` (pod Codexem z `--sandbox` i `proceed-in-sandbox`) | `default` | `acceptEdits` |
| Automatyczny: `auto` w Claude Code i Groku, `auto_review` w Codexie, `build` w Pi | `auto` | `workspace-write`, `auto_review` | `auto` | `build` | `auto` |
| Pełny dostęp | bez ograniczeń | bez ograniczeń | bez ograniczeń | `yolo` | `bypassPermissions` |

Tryby różnych CLI nie są identyczne. Pod zarządcą Claude Code, Grok Build lub Pi w zwykłym
trybie z pytaniami agent Codex dostaje piaskownicę `read-only` (bez `--add-dir`),
bo inaczej edytowałby pliki bez pytania. W trybie `plan` samego Claude Code
powłoka zarządcy i agenta Claude Code nadal może zapisywać pliki. Pi nie ma
trybu edycji bez pytania, więc dostaje ostrożniejszy `default`. Pi bez rozszerzenia
`pi-permission-modes` nigdy nie pyta, dlatego agent dostaje tylko narzędzia
odczytu, a w trybie edycji i automatycznym także `edit` i `write`.
Adapter bez `write_args` zawsze tylko czyta.

Agent działa bez okna i nikt nie odpowie tam na prośbę o zgodę. Gdy tryb
wymaga zgody, CLI odmawia, a zarządca od razu podaje Ci nazwę agenta
i narzędzia. Możesz wtedy przełączyć tryb swojego CLI.

Zespół bez zapisu plików (także z powłoki) uruchomisz przez
`parley codex --sandbox read-only` albo `parley pi --perm plan`. Bez
rozszerzenia użyj `parley pi --tools read,grep,find,ls`. W
`parley claude --permission-mode plan` wyłączone są narzędzia edycji, ale
powłoka Claude Code działa według jego reguł.

Agent tego samego CLI dostaje też opcje narzędzi zarządcy.

| CLI | Przekazywane opcje |
|---|---|
| Claude Code | `--allowedTools`, `--disallowedTools`, `--tools`, `--mcp-config`, `--plugin-dir` i pełne `--settings`. W trybie tylko do odczytu przechodzą same reguły `deny` i `ask`. |
| Codex | `-c`, `--enable`, `--disable`, `--search`, `--yolo` |
| Grok Build | `--tools`, `--disallowed-tools`, `--allow`, `--deny`, `--sandbox`, `--no-subagents`, `--no-memory`, `--disable-web-search` |
| Pi | `--tools`, `--exclude-tools`, `--no-tools`, `--extension`, `--no-extensions`, `--skill` |

Dodatkowe katalogi z `--add-dir` mogą trafić też do agentów innego CLI,
jeśli pozwala na to ich tryb. Zakaz całej powłoki, edycji lub wyszukiwania w sieci obejmuje także
agentów innych CLI, o ile mają odpowiednik. Antigravity nie pozwala
wyłączyć wyszukiwania. Codex mimo zakazu powłoki może uruchomić polecenie
przez Twój serwer MCP, jeśli taki serwer to umożliwia. Reguły dla części narzędzia,
np. `Bash(rm:*)`, oraz zakazy z plików ustawień CLI działają tylko w tym
samym CLI. Wyjątkiem jest agent Grok pod Claude Code. Dostaje reguły podane przy
starcie, o ile ma odpowiednie narzędzie, a zgody na polecenia tylko te z `*`
na końcu. Zgodę na pliki dostaje, gdy obejmuje ona i `Edit`, i `Write`. Przy `--strict-mcp-config` nie używa żadnych serwerów MCP. Model, wysiłek, instrukcje i opcje rozmowy zostają u zarządcy.
Jeśli ograniczenia nie da się przekazać, Parley wypisze jego nazwę przy
starcie. Gdy Parley nie odczyta opcji startowych, nie uruchomi agentów
i poprosi o ponowne otwarcie okna przez `parley resume`.

Te ograniczenia zarządcy blokują start agenta, gdy jednym z nich jest Grok:

| Zarządca | Agent | Ograniczenie |
|---|---|---|
| Claude Code | Grok | `--restricted` oraz piaskownica włączona przez `--settings` |
| Claude Code | Grok | zakaz, który Grok rozumie inaczej: ścieżka z `..`, przez dowiązanie lub do całego `~/`, `/` albo `./`, cudzysłów, przecinek, nawias lub `?` we wzorcu, serwer MCP z wtyczki, nieznane narzędzie |
| Pi | Grok | zakaz z `*`, który może objąć serwery MCP, np. `*mail*` |
| Codex bez pełnego dostępu | Grok | własny profil uprawnień w `default_permissions`, także z pliku konfiguracji |
| Codex w `workspace-write` | Grok | `permissions` podane przez `-c` oraz `exclude_slash_tmp` i `exclude_tmpdir_env_var` |
| Grok Build | inne CLI | `--tools`, `--no-subagents`, `--no-memory`, piaskownica inna niż `off` oraz zakazy inne niż całej powłoki, edycji lub sieci |
| dowolny | Grok tylko do odczytu | brak choćby jednego dozwolonego narzędzia odczytu |

Zakaz ścieżki z Claude Code, np. `Read(./secrets/**)`, obejmuje u agenta Grok
foldery o tej nazwie na każdym poziomie. Własny profil Codexa blokuje Groka także
wtedy, gdy podasz `--sandbox read-only` lub `workspace-write`. Nieczytelny plik
konfiguracji Codexa też blokuje jego start.

Agenci widzą te same zmienne środowiska co zarządca, np. tokeny i proxy.

Opcje startowe dotyczą bieżącego uruchomienia. Wyjątkiem jest start tylko
do odczytu. `parley resume` zachowuje go i pokazuje obowiązujący tryb.
Zapis przywrócisz, podając inny tryb, np. `parley resume ID --sandbox
workspace-write` albo `parley resume ID --permission-mode default`.

Własny `--settings` w Claude Code działa razem z hookami Parley. Wyjątkiem
jest `disableAllHooks`. Agenci zachowują wtedy tryb ze startu, a Parley
mówi o tym Tobie i zarządcy.

Tryb tylko do odczytu nie przywraca narzędzi, które wyłączysz przy starcie.
Gdy Pi działa z `--tools` bez `web_search`, agenci też nie szukają w sieci.
Gdy zabronisz `Edit` lub `Write` w Claude Code albo Pi, Codex tylko czyta,
bo edytuje pliki także przez powłokę.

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

W zwykłej interaktywnej sesji w terminalu (Claude Code ≥ 2.1.333 bez
`disableAllHooks`, Codex, Grok z dostępem do powłoki, Pi) zarządca kończy turę zaraz po zleceniu pracy
i jest od razu dostępny do rozmowy. Gdy którykolwiek agent skończy albo pojawi
się alarm lub pytanie, Parley budzi zarządcę automatycznie (`asyncRewake` w Claude Code,
`codex queue` w Codexie, polecenie w tle w Groku, rozszerzenie w Pi),
zachowując częściowo wpisany tekst
w polu edycji. W tym czasie sam Parley informuje terminal o trwającej pracy
ogólnymi sekwencjami **Program Status Protocol (OSC 7501)** pod własnym
identyfikatorem serwera `id=parley/PID` (`working` z liczbą pracujących agentów, `blocked`
z `kind=question` przy pytaniu, `clear` po zakończeniu, `stop`, zamknięciu lub
awarii serwera — bez treści zadań ani nazw agentów). W `tmux` sekwencje przechodzą przez passthrough przy
`allow-passthrough on|all`.

W Claude Code, Codexie i Pi, gdy budzenie jest niepewne (`-p`, `--print`, `codex exec`,
przekierowane wejście/wyjście, starszy Claude Code `< 2.1.333`, `disableAllHooks`
w dowolnym pliku ustawień, hooki Codeksa wyłączone opcją lub w `config.toml`,
`--private`), Parley zachowuje dotychczasowe czekanie: utrzymuje turę otwartą
w `wait()` (30 s, 30 s, potem 90 s z poszanowaniem krótszego limitu klienta)
z narzędziem `yield_turn` na wypadek pytania do użytkownika lub prośby, by nie
czekać. Gdy hooki okażą się wyłączone dopiero w trakcie sesji albo czekają na
zatwierdzenie w Codexie, Parley mówi zarządcy przy odpowiedziach narzędzi, żeby
nie kończył tury i wywoływał `wait()`. Sesje otwarte przed aktualizacją do końca
działają po staremu.

Poza Grokiem `wait()` czeka na zdarzenia z całego zespołu i wraca po pierwszym z nich.
Jeśli zarządca czeka na wynik Anny, a Bartek zgłasza błąd, Parley przerywa
oczekiwanie. Anna pracuje dalej. Niepotwierdzone zdarzenia zapisują się
z zespołem i wracają przy wznowieniu.

Parley może obudzić bezczynny czat **tylko w interaktywnej sesji w terminalu**.
Przy `parley claude -p`, `parley codex exec`, `parley pi -p` lub przekierowaniu
wejścia albo wyjścia Parley kończy pracę zaraz po odpowiedzi, bez nasłuchiwania.

W Claude Code nasłuch przez hook `Stop` trwa do 7 dni od zakończenia
tury zarządcy. Po wygaśnięciu nasłuchu Parley nadal powiadamia o sprawach
wymagających uwagi. Po wysłaniu sygnału budzenia czeka do 60 sekund,
aż zarządca podejmie pracę.

Codex używa kolejki bieżącego wątku, a Pi tymczasowego rozszerzenia.
W Codexie sygnał Parley może wyglądać jak wiadomość użytkownika.
Służy wyłącznie do sprawdzenia kolejki.

**Po aktualizacji Parley do 1.0** zatwierdź ponownie hooki Parley,
gdy Codex o to poprosi. Ich stan sprawdzisz przez `/hooks`. Bez zatwierdzenia
Parley nie obudzi zarządcy. Nadal działa domyślne powiadomienie systemowe.

Jedno zdarzenie budzi zarządcę najwyżej raz. Gdy sygnał do niego nie dotrze,
Parley ponowi go po następnej turze. Budzenie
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
pracuje. Kilka zdarzeń zespołu naraz daje jeden komunikat. Gdy wiadomość z innej
sesji nie może obudzić zarządcy, Parley powiadamia Cię raz o czekającej
poczcie, bez treści i nazwy nadawcy. Wiadomości między agentami pozostają
w skrzynkach bez osobnych powiadomień.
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
jeden komunikat. W Groku wróć do poprzedniej rozmowy w tym samym oknie
i napisz w niej wiadomość. W pozostałych CLI komunikat podaje `parley resume ID`.
Po powrocie do zespołu Parley nie powtarza tego, co już zgłosił.

| Stan | Co zobaczysz |
|---|---|
| nie ustawiono | Powiadomienia w zwykłych sesjach. Gdy hooki nie zgłaszają stanu tury, Parley przypomina o nieodebranym zdarzeniu po 60 sekundach. |
| `on` | Także sesje prywatne. Ich komunikat nie zawiera nazwy projektu ani agenta. |
| `off` | Bez powiadomień. Zdarzenia MCP i budzenie czatu działają nadal. |

Włącz je przez `parley notify on`, wyłącz przez `parley notify off`.
Przy zagnieżdżeniu Parley szuka najbliższego terminala lub multipleksera
w drzewie procesów. Gdy drzewo tego nie rozstrzyga, sprawdza zmienne
środowiska. Jeśli zmienne tmux lub Herdr są niepełne albo multiplekser
nie potwierdzi, że panel należy do sesji, Parley używa terminala
z `TERM_PROGRAM`. Gdy `TERM` nadal wskazuje na multiplekser, wybiera pulpit.
To środowisko decyduje, czy kliknięcie przeniesie Cię do właściwej karty.

| Środowisko sesji | Gdzie trafia powiadomienie |
|---|---|
| Rex, Ghostty, WezTerm, iTerm2, kitty | Do terminala sesji przez odpowiednio OSC 777, 9 (iTerm2) lub 99 (kitty). |
| Herdr | Po sprawdzeniu właściciela panelu Parley wywołuje `herdr notification show`. Sposób wyświetlenia zależy od `[ui.toast]`. Herdr nie udostępnia wyboru docelowego panelu dla tego polecenia. |
| tmux | Do rozpoznanego terminala zewnętrznego, jeśli panel należy do sesji i `allow-passthrough` ma wartość `on` lub `all`. Przy `on` tmux przekazuje sekwencje tylko z widocznych paneli, więc z niewidocznego powiadomienie trafia na pulpit. Parley nie zmienia tej opcji. |
| Zellij | Od wersji 0.45 przez OSC 777 zgodnie z ustawieniami Zellij. W wersjach 0.44.1–0.44.3 przez OSC 99, który musi obsługiwać również terminal zewnętrzny. |
| Terminal.app, nierozpoznane lub nieobsługiwane środowisko | Na pulpit przez `osascript` na macOS lub `notify-send` na Linuksie. Nie ma gwarancji powrotu do karty. |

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
w samym CLI. `--refresh` wymusza odświeżenie katalogu przez `agy models`
i `grok models`.
Parley czyta też lokalne katalogi Codexa i Claude Code. W przypadku Pi
może zapytać lokalny serwer LM Studio o listę modeli. `available: false`
przy Pi lub Groku oznacza niedostępnego agenta. Sprawdź serwer LM Studio
lub katalog i wersję Groka.

**Narzędzia agentów.** Poza trybem tylko do odczytu o dostępie do powłoki,
MCP, wtyczek, skilli i hooków decydują ustawienia CLI użytkownika i projektu.
Agent działa w bieżącym katalogu bez okna. Parley nie zatwierdza próśb
o dostęp ani nie nadaje projektowi zaufania. Zależnie od konfiguracji CLI
narzędzia mogą też działać poza katalogiem projektu.

| Agent | Działanie bez okna |
|---|---|
| Codex | Jeśli zarządca, konfiguracja i wybrany profil nie określają piaskownicy, Parley przekazuje `--sandbox workspace-write`. Obowiązują zasady zgód i zaufania Codexa. Parley oznacza wykryte wymagane serwery jako opcjonalne na czas uruchomienia. |
| Claude Code | `--permission-prompts none` zachowuje tryb uprawnień, reguły i hooki. Nierozstrzygnięte prośby kończą się odmową. Wymaga Claude Code 2.1.259 lub nowszego. |
| Grok Build | Korzysta z własnego profilu, MCP, wtyczek i hooków. Parley blokuje narzędzia i hooki zarządcy Parley. Przy `workspace-write` Codexa agent dostaje piaskownicę `workspace`. |
| Pi | Używa LM Studio. Pi stosuje zapisane zaufanie i ustawienie `defaultProjectTrust`. Polecenia powłoki mogą działać z prawami konta użytkownika. |
| Antigravity (`agy`) | Stosuje własny tryb i reguły. Od wersji 1.5.14 tryb `auto` pozwala czytać pliki poza projektem. W trybie `ask` Parley ustawia `write_file(*)` na `ask`, w `auto` (oraz w `accept-edits` pod Codexem i Pi) dopuszcza w sesyjnym `--settings` zapis w katalogach tymczasowych (`/tmp`, `$TMPDIR`) i przekazuje katalogi `--add-dir` zarządcy (z zachowaniem jego zakazów oraz reguł z `settings.json` użytkownika), a pod Codexem `workspace-write` włącza też `--sandbox` z `toolPermission: proceed-in-sandbox`. W `auto` podpowiada, by polecenia wymagające sieci, lokalnych połączeń/gniazd, informacji o procesach, plików poza projektem, zapisów w `.git`, symulatorów, urządzeń, przeglądarki, testów i kompilacji oraz nadpisywanie istniejących plików spoza git, projektu, `--add-dir` i katalogów tymczasowych uruchamiał przez `run_command` poza piaskownicą (`BypassSandbox: true`, pod oceną trybu `auto`), a bez potrzeby nie czytał `.env`. Jeśli nieobsłużona prośba o zgodę przerwie turę `agy` bez odpowiedzi, Parley automatycznie wznawia tę samą sesję (do 2 razy, w `ask` raz) z informacją o odmowie, bez ponawiania ani obchodzenia operacji. |

W trybie `auto_review` agent Codex prosi od razu o ocenę poleceń, które
wymagają wyjścia z piaskownicy, np. kompilacji, testów i zapisu w `.git`.
W dzienniku zespołu zdarzenie `permission_denied` podaje agenta, CLI, tryb
i narzędzie bez argumentów polecenia.

W trybie `plan` zarządcy Claude Code agent Claude Code używa własnego trybu
`plan` z regułami projektu, powłoką (która nadal może zapisywać) i MCP.
Pod Codexem tylko do odczytu oraz Grokiem i Pi w trybie `plan` ten agent ma
narzędzia odczytu i sieci bez powłoki, MCP i hooków projektu (`disableAllHooks`),
przy zachowaniu reguł `deny` projektu.
Pozostali agenci tylko do odczytu nie mogą wywoływać narzędzi MCP, bo serwery
mogą zapisywać pliki poza piaskownicą. W Groku samo `--tools` ogranicza
narzędzia wbudowane, dlatego Parley blokuje tam też `search_tool`, `use_tool`
i wszystkie wywołania `MCPTool(*)`. Wyłącza też pamięć, podagentów i hooki
wczytywane z ustawień Claude Code i Cursora. Własnych hooków Grok nie pozwala
wyłączyć. Działają w jego piaskownicy `read-only`, która nie daje zapisu w projekcie.
Agent Codex wyłącza też wtyczki i pomija
pliki `.rules` (w tym zakazy), bo reguła `allow` może uruchomić polecenie
poza piaskownicą. Pod zarządcą Codex jego powłoka nie ma wtedy sieci.
Wyszukiwanie w Codexie podlega osobnym ustawieniom CLI.
`models` i `list` pokazują wykryte lokalnie nazwy serwerów bez nawiązywania
połączeń z tymi serwerami. Lista może być niepełna i obejmować wpisy
z projektów, którym CLI jeszcze nie ufa. Agent nie uruchomi własnego
`parley_team` ani hooków zarządcy. Ustawienie `delegate` steruje tworzeniem
podagentów w zespole Parley. O dostępności natywnych podagentów decyduje CLI.
Takie procesy nie pojawiają się w monitorze jako osobni agenci Parley.

Gdy CLI oznaczy odmowę w strumieniu zdarzeń, zarządca zobaczy
`denied`, podane przez CLI nazwy narzędzi w `denied_actions` oraz
`denial_hint`. Każde nowe narzędzie daje osobne zdarzenie. Sam kod wyjścia polecenia nie wystarcza do wykrycia odmowy.
Gdy tura kończy się błędem, Parley podaje krótką rozpoznaną przyczynę,
np. `not logged in`. Gdy nie rozpozna przyczyny lub używasz własnego
adaptera, pokazuje do pięciu ostatnich wierszy stderr bez wierszy, które
wyglądają na sekret. Jeśli pominie wszystkie, uruchom to CLI w terminalu.
Dla Groka Parley podaje tylko stałe komunikaty o błędach.

### Ile zostało do wykorzystania

`parley quota` odświeża dostępne pomiary i pokazuje pozostały procent
oraz czas odnowienia dla każdego znanego okresu. Parley pyta AGY
(`agy usage --json`) i Codexa (`codex app-server`) najwyżej raz na pięć
minut. Limit Claude pobiera z API Anthropic, również najwyżej raz na pięć
minut, i łączy z danymi przekazanymi w trakcie pracy agenta. Pi z LM Studio
działa lokalnie. Odczyt nie wysyła zadania do modelu.

Parley odczytuje limit planu Groka przez `grok usage --json`.
Na wspólnym koncie Grok Build i Cursor mogą zużywać tę samą pulę.
Gdy nie zna długości okresu, pokazuje pozostały procent i termin odnowienia
bez oceny tempa. Stary pomiar nie uruchamia alarmów. Jeśli konto nie
udostępnia limitu planu, zobaczysz `unknown`.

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
`ok` oznacza aktualny odczyt, `behind` zużycie szybsze niż upływ czasu
(zapas najdłuższego okna `<= -5`, wyjście przy `>= 0` lub po resecie, osobno
dla pul AGY; brak zapasu lub nieaktualny odczyt nie daje `behind`),
`stale` starsze dane, `unknown` brak wiarygodnego pomiaru, `local` pracę lokalną.
Nieznany limit nie oznacza, że dostępne jest 100%.

**Zanim powstanie zespół**, zarządca dostaje skrót limitów zainstalowanych
CLI. Na starcie i po wznowieniu widzi po jednym wierszu na dostawcę,
a w przypadku AGY osobny wiersz dla każdej puli.
Przy kolejnych wiadomościach skrót wraca po istotnej zmianie. Zarządca
sam dobiera skład do zadania, możliwości modeli i limitów u dostawców.

Zapas względem czasu (`headroom`) to pozostały procent limitu minus procent czasu, który
został do odnowienia **najdłuższego okna** (powyżej 24 h, zwykle tygodniowego).
Claude z 81% tygodniowego limitu na 4 dni i 5 godzin ma zapas +21, a Codex z 96%
na 6 dni i 11 godzin tylko +4. Nieużywane długie okno (100% bez terminu odnowienia)
ma zapas 0. Gdy długiego okna brakuje lub zostało już odnowione, zapas jest
nieznany (`null`) — krótsze okno nigdy go nie zastępuje.

Krótsze okna (do 24 h, np. 5 h) działają jako bramka (`short_window`: `ok`,
`tight`, `low`, `exhausted` lub `unknown`), oceniana na moment pomiaru.
Okno jest napięte (`tight`), gdy pozostało najwyżej 50% poniżej równego tempa,
najwyżej 20% na co najmniej 15 minut przed odnowieniem albo prognoza wyczerpie je przed
odnowieniem w ciągu 60 minut (przy zapasie okna względem czasu dopiero przy trwałym
spadku co najmniej 10 pkt w co najmniej 5 min potwierdzonym najnowszym odczytem;
poniżej równego tempa nadal wystarcza spadek co najmniej 2 pkt). Stan `tight` znika z
nowszym odczytem, który go nie potwierdza, lub po odnowieniu okna (odnowione krótkie okno
przy znanym długim ma stan `ok`). Dostawca w stanie `behind` nigdy nie wyprzedza w
`alternatives` dostawcy z dodatnim zapasem tygodniowym. Gdy agent pracuje
lub czeka w kolejce na napiętej puli, zarządca dostaje wczesne zdarzenie `quota_tight`
(bez powiadamiania użytkownika), a podczas aktywnej pracy przy napiętym oknie,
limicie najwyżej 60% lub co najmniej 2 działających agentach na puli z krótkim
oknem Parley odświeża AGY i Codexa co 60 sekund.

Pule AGY mają osobne limity, więc zarządca ocenia agenta AGY według puli jego modelu.
Domyślnie z AGY korzysta z Gemini (do implementacji, badań i przeglądu). Nazwane
pule AGY spoza Gemini mają znacznik `on_request: true`, nie trafiają do `alternatives`
i są używane tylko na wyraźną prośbę użytkownika.
Po odnowieniu okna Parley nie pokazuje już dawnego zużycia.

Gdy brakuje pomiaru lub jest stary, przed `set_team` albo `spawn` ma
wywołać `models`. To narzędzie czeka do 3 sekund na odświeżenie limitów
AGY, Codexa i Claude. Pomiar Groka może dotrzeć później. Jeśli limitu Claude nie da się
odświeżyć, `models` podaje przyczynę i ostatni pomiar. Starszy pomiar Claude nadal liczy się
przy wyborze dostawcy, jako szacunek z podanym wiekiem.

Skrót znajdziesz też w odpowiedzi `list` oraz po `spawn`, `set_team`,
`send` i `round`. Parley korzysta z ostatnich zapisanych odczytów.
Start sesji nie czeka na zakończenie odświeżania w tle.

Parley oblicza, ile procent czasu zostało do końca okna, i dzieli wynik
przez cztery. Ostrzega, gdy **pozostały procent limitu** spadnie do tego progu lub
poniżej. Zapas względem czasu nie wpływa na ostrzeżenie.
Próg wynosi co najmniej 10%. Jeśli do odnowienia zostały 4 z 5 godzin
(80% czasu), próg wynosi 20%. Pozostałe 16% limitu wywoła wtedy ostrzeżenie.
Te same 16% na ostatnie 10 minut wystarczy, by uniknąć alarmu.
Bez długości okna lub terminu odnowienia obowiązuje próg 10%.
Jeśli termin odnowienia jest znany, ostrzeżenie pozostaje ważne
do tego terminu lub do uzyskania nowego pomiaru, także po 5 minutach.

Podczas pracy zespołu mały limit i jego wyczerpanie mogą [obudzić zarządcę](docs/events.md#limity-dostawców).
Przed zleceniem pracy zarządca sprawdza limity. Gdy limit jest mały lub
wyczerpany, od razu kieruje **nową pracę** do odpowiedniego agenta
u innego zainstalowanego dostawcy, zaczynając od największego zapasu
względem czasu. W razie potrzeby
tworzy agenta. Po przydziale jednym zdaniem informuje Cię, co zmienił
i dlaczego. Pyta wcześniej, jeśli zmiana koliduje z Twoim wyborem
dostawcy lub modelu, prywatnością albo ograniczeniami kosztów.

Zarządca nie przerywa trwającej tury. Jeśli limit dostawcy już ją przerwał,
zarządca sprawdza wyniki i zmiany w plikach, po czym przekazuje nowemu
agentowi tylko pozostałą pracę. Zachowuje dotychczasowych agentów, chyba
że poprosisz o ich usunięcie. To zarządca przydziela zadania. Gdy dostawca
jest w stanie `behind` (zarządca dostaje raz na epizod zdarzenie
`quota_behind`, bez powiadamiania użytkownika), a inny zainstalowany dostawca
ma `headroom >= 0` i krótkie okno `ok` (bez pul `on_request`), nowe zlecenie
(`spawn`, `set_team`, `round`, `send`, zmiana modelu/CLI w `update` lub szablon)
bez parametru `quota_reason` nic nie uruchamia i zwraca
krótkie pytanie `quota_choice` z liczbami obu stron i alternatywami. Górny
`quota_reason` w `spawn` i `set_team` jest domyślny dla pozycji bez własnego,
a powód z `set_team`, szablonu lub `update` obejmuje pierwsze zadanie agenta.
Z dowolnym niepustym, ogólnym `quota_reason` (do 200 znaków, bez danych
prywatnych ani treści zadania) zlecenie rusza od razu — Parley nie
ocenia powodu, nie liczy wyjątków i niczego nie zakazuje. Powód zapisuje się
w dzienniku (w `--private` tylko fakt jego podania) i widać go w `list`.
Trwające tury, delegacja w przyjętej turze (dziedziczy powód rodzica),
odpowiedź użytkownika na pytanie agenta, `stop`,
wznowienia i zadania już w kolejce przechodzą bez pytania, a przy braku
alternatywy zlecenie rusza normalnie z informacją w wyniku.

W `parley quota --json` pole `windows` zawiera okresy rozliczeniowe.
`remaining_percent` to pozostały procent, a `resets_at_ms` to termin odnowienia w milisekundach
od początku epoki Unix. Wartość `null` oznacza brak pomiaru.

## Monitor i dziennik

```bash
parley monitor                    # aktywne sesje ze wszystkich projektów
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

Widok zespołu (`ID`, `--local`, `--all`) pokazuje na jednym ekranie karty
agentów. Karta pokazuje nazwę, model, poziom wysiłku (`effort`), bieżącą
czynność, łączny czas pracy i wykres aktywności. Łącznik świeci, gdy agent
czeka na wynik podagenta. W małym oknie monitor skraca karty nawet do
jednego wiersza na agenta.

Żółta ramka oznacza pytanie do Ciebie, a czerwona oznacza błąd lub limit.
Na wysokiej karcie obok pytania jest miejsce na czas pracy i wykres. Na skróconej
karcie pytanie zajmuje ich miejsce. Treść pytania widać tylko w Twoim
interaktywnym terminalu. Odpowiedz w czacie zarządcy.

Im częściej agent używa narzędzi i im więcej tekstu pisze, tym wyższy wykres.
Skala jest wspólna dla wszystkich agentów. Prawa krawędź pokazuje chwilę obecną.
Przerwy w pracy zostawiają puste miejsce, a długie polecenie widać jako
niski, równy pas. Codex nie zgłasza postępu w trakcie takiego polecenia,
a tekst przekazuje całymi wiadomościami.
Własne adaptery nie przekazują danych o aktywności.

Klawisz `t` zmienia okres wykresu (1 min, 5 min, 30 min, całość), a `k`
zmienia kolory. Monitor zapisuje wybór kolorów w `~/.config/parley/monitor.json`.
Strzałki ↑/↓ przewijają widok, a `q` zamyka monitor.

Gdy brakuje miejsca, monitor może zwinąć całą grupę (agenta wraz
z podagentami), jeśli nikt w niej nie pracuje od co najmniej 5 minut.
Grupy z pytaniem lub błędem pozostają rozwinięte. Klawisz `a` pokazuje
zwinięte grupy lub ponownie je ukrywa.

Wykresy i treść pytań są dostępne, gdy sesję i monitor uruchomisz z tego
samego pliku programu. Po aktualizacji uruchom sesję ponownie. Po każdym
restarcie sesji wykresy zaczynają się od nowa.

Zapisane sesje znajdziesz w `parley sessions`, zdarzenia w `parley logs`,
a zużycie w `parley stats`. Historię przeszukasz przez `parley memory search TEKST`.

Limity pokazują w obu widokach, ile zostało. W widoku globalnym przy procencie
jest nazwa okna, a `↻` oznacza czas do odnowienia, np.
`claude 5h 42% ↻2h10, 7d ↻6d14h`. Gdy brakuje miejsca, monitor skraca ten zapis.
Monitor korzysta z ostatnich odczytów i sam nie odpytuje dostawców.

W widoku zespołu procent i wypełnienie paska to pozostały limit, a jasna kreska
to czas, który został do odnowy. Kreska przesuwa się w lewo i jest przy początku
paska w chwili odnowy. Jeśli wypełnienie sięga za kreskę, przy tym tempie limitu
wystarczy do odnowy. Jeśli kończy się przed kreską, zużywasz go za szybko.
Małej różnicy może nie być widać, wtedy o tempie mówi kolor.

Kolor paska i liczby zależy od tempa, a nie od tego, ile limitu zostało:

- **spokojny**: limitu wystarczy do odnowy (z tolerancją 1 punktu procentowego),
  nawet gdy zostało go mało,
- **pomarańczowy**: zużywasz go za szybko,
- **czerwony**: zostało mniej niż połowa tego, co potrzeba do odnowy przy równym
  zużyciu, albo limit się skończył.

Gdy długość okna lub czas odnowy są nieznane, nie ma kreski, a pasek jest
pomarańczowy poniżej 50% limitu i czerwony poniżej 20%. Wyjątkiem jest Grok.
Przy nieznanej długości okna monitor ostrzega, gdy zostało 10% lub mniej,
a na czerwono pokazuje dopiero 0%. Stary pomiar Groka jest szary.
Kreski nie ma też na bardzo krótkim pasku.

Obok procentu jest czas do odnowy, np. `1h10` lub `6d14h`. Puste miejsce
oznacza, że czas jest nieznany. W wąskim oknie monitor skraca zapis albo
przenosi czasy na dolną ramkę w kolejności pasków.

Gdy monitor ma pokazać co najmniej trzy karty limitów i brakuje miejsca
w jednym rzędzie, układa je w dwóch. Każda widoczna pula AGY ma osobną kartę.
Karty agentów mają pierwszeństwo: gdy brakuje na nie miejsca albo drugi
rząd obniżyłby karty, kiedy agent czeka na odpowiedź, limity wracają do
jednego rzędu. Słowo `stare` przy nazwie dostawcy oznacza nieaktualny pomiar.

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

W sesjach nieprywatnych dziennik (`parley logs`) zapisuje też bez treści
rozmów dwa rodzaje zdarzeń związanych z czasem obsługi:

- `user_handling` — pomiar po stronie zarządcy z podziałem na `stage`:
  `first_response` (`first_response_ms` do pierwszej odpowiedzi, gdy praca
  trwa w tle lub czekają nieodebrane wyniki) oraz `final` (`final_response_ms`
  od wiadomości użytkownika do końcowej odpowiedzi; przy wznowieniu przez
  budzenie także `last_turn_ms` i `async_resumed: true`). Brak `final` **nie
  oznacza braku odpowiedzi** — pojawia się, gdy korelacja zostanie przerwana
  (np. przez wcześniejszą pracę w tle, przerwanie lub błąd tury), użytkownik
  wyśle kolejne wiadomości przed zakończeniem sprawy, w trybie bez budzenia
  albo w Groku po budzeniu (Grok mierzy odpowiedź synchroniczną lub
  `first_response`, bez przypisywania asynchronicznego `final` po wznowieniu).
  W takich sytuacjach zarejestrowane czasy mogą być zaniżone względem
  pełnego czasu zakończenia wszystkich zadań.
- `result_delivered` — zdarzenie dla konkretnego agenta i tury (`turn`,
  `status`, `delivered_ms`, `delivery_delay_ms`), pokazujące opóźnienie
  pierwszego faktycznego odbioru wyniku lub pytania przez imienne
  `wait({"name": ...})` względem zakończenia tury agenta.

## Powrót do pracy

W tym samym katalogu `parley sessions` pokazuje zapisane sesje, od ostatnio
używanej: czas, temat rozmowy, CLI, ID i agentów.

```text
  5 min temu     Powtarzające się ograniczenia  claude  aa266e4aabf6  diagnoza, testy
● dziś 14:20     Limity w monitorze             codex   c36ded519fe2  recenzja
  wczoraj 21:03  prywatna                       claude  d40eb6ee1a16  analiza

● otwarta teraz w innym oknie
```

Czas oznacza ostatnią odpowiedź zarządcy lub ostatnią pracę agentów, a nie
samo otwarcie sesji. Temat to tytuł widoczny w CLI zarządcy. W Groku
i przy braku tytułu w innym CLI zobaczysz początek pierwszego pytania z pamięci projektu albo „bez tematu”.

`parley resume` otwiera tę samą listę. Wybierz sesję strzałkami lub numerem
i naciśnij Enter. Esc lub `q` zamyka listę. Jedyna sesja otworzy się od razu,
a bez terminala, np. w potoku, Parley wybierze ostatnio używaną.
W poleceniu `parley resume ID` podaj krótkie ID Parley albo pełny
identyfikator rozmowy zarządcy. Parley wybierze właściwe CLI. Jeden zapis
może być otwarty tylko raz.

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

W Groku wiadomość użytkownika wybiera zespół danej rozmowy. Wyniki i pytania
z rozmowy w tle czekają, aż do niej wrócisz i napiszesz w tym samym oknie.
Dopóki Grok czeka na zgodę na użycie narzędzia Parley w innej rozmowie,
możesz pisać dalej. W razie konfliktu dokończ lub anuluj poprzednie wywołanie.

W Claude Code, Codexie i Groku trwające tury kończą się w poprzednim zespole.
Zostaw okno otwarte do końca ich pracy, bo zamknięcie CLI zapisuje stan
i przerywa te tury, także po nagłym zamknięciu terminala. Dopóki pracują, `parley resume ID` w innym oknie
poprosi o zaczekanie. Nowy zespół ma bieżące prawa zarządcy. Pi zamyka połączenie z agentami
przy zmianie rozmowy, więc Parley najpierw wyświetla informację i czeka
na koniec pracy, najwyżej minutę. Potem anuluje zmianę i możesz ją
ponowić później. Nadal obowiązują zasady zapisu agentów tymczasowych
(`persistent: false`) i ustawienia pamięci projektu.

W Claude Code, Codexie i Groku przełączanie wymaga aktywnych hooków Parley.
Jeśli Codex poprosi o ponowne zatwierdzenie, sprawdź je przez `/hooks`.

**Zamknięcie terminala z czatem kończy pracę zespołu.** Zamknięcie samego
monitora jej nie przerywa. Przez `parley resume ID` w katalogu projektu
wrócisz do każdego zapisanego zespołu, także z dawnej sesji w tle.
Przerwane zadania czekają wstrzymane, aż sprawdzisz pliki. Jeśli Parley
znał projekt tylko z obserwacji przez usługę, uruchom w nim zwykłą sesję
albo połącz go przez `parley requests link KATALOG`.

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
pozostać niewidoczne. W interaktywnej sesji Claude Code, Codexa lub Pi
wiadomość budzi bezczynnego zarządcę także wtedy, gdy nie ma agentów.
W Groku budzi go działający pomocnik. Parley nie uruchamia go na stałe
tylko dla poczty. Bez nasłuchu dostajesz powiadomienie zgodnie z ustawieniem
`parley notify`, a zarządca zobaczy przypomnienie przy następnej turze.

Zarządca sprawdza `inbox()` i od razu mówi Ci, która sesja na co czeka.
Skrzynka pokazuje do 10 wiadomości i liczbę pozostałych (`remaining`).
Odbiorca potwierdza obsłużone wpisy pojedynczo przez `inbox({"ack":3})`.
Wiadomość nie zleca pracy, nie daje zgody ani nie upoważnia do wysłania
zgłoszenia. Na same informacje i potwierdzenia zarządca nie odpowiada.

Parley łączy serię wiadomości w jeden sygnał. Żeby dwie sesje nie budziły
się bez końca, sama poczta może obudzić każdą z nich najwyżej trzy razy,
dopóki nie napiszesz w niej kolejnej wiadomości. Potem Parley powiadamia
Ciebie. Wyniki, pytania i alarmy agentów oraz zgłoszenia z innych
projektów nadal mogą obudzić zarządcę.

## Prywatność

```bash
parley codex --private
```

`--private` pomija pamięć projektu, udostępnianie aktywności, pocztę
między zespołami i zgłoszenia między projektami. Nie działa też
automatyczne budzenie bezczynnego czatu.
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
na liście globalnej, jak i w widoku zespołu.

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

## Narzędzia zarządcy

Poniższe wywołania należą do serwera MCP `parley_team`. W zwykłej
rozmowie wystarczy, że opiszesz zarządcy, co chcesz zrobić.

| Narzędzie | Zastosowanie |
|---|---|
| `models` | CLI, modele, narzędzia agentów i ostatnie pomiary w `quota`. |
| `set_team`, `spawn` | `spawn`: domyślnie nowy agent z czystym kontekstem i nazwą od zadania (także dla panelu, gdy inni agenci pracują lub mają zostać); `set_team`: podmiana całego bezczynnego składu lub nowy panel. |
| `round` | Wspólne zadanie dla panelu. `independent` zbiera osobne odpowiedzi, `consult` udostępnia raporty poprzedniej rundy uczestnikom. |
| `send` | Dalsza wiadomość do istniejącego agenta (gdy potrzebny jest jego kontekst) albo odpowiedź na pytanie. Przy dłuższym kontekście (po kilku turach) bezczynnego agenta dodaje wskazówkę `context_hint`. Zajęty agent kolejkuje wiadomość; `resume_pending: true` wznawia wstrzymaną pracę na żądanie. |
| `list` | Krótki stan zespołu, m.in. czas pracy `work_ms`, czas ciszy `silent_ms`, liczba narzędzi `tools` i powtórzeń `repeats`. |
| `inspect` | Ostatnie operacje (`operations`), podsumowania tur (`turns`) albo oczyszczony podgląd wyniku (`result`). |
| `wait` | Odbiór zdarzeń całego zespołu lub wyniku wskazanego agenta. |
| `update` | Zmiana profilu lub ustawień; zmiana modelu, `effort` lub roli zachowuje rozmowę, nową sesję otwiera `clear_memory: true` lub zmiana backendu. Zmiana `persistent` wymaga zakończenia lub zatrzymania aktywnej/zakolejkowanej/wstrzymanej pracy i odebrania zaległych wyników przez `wait(name)` (włączenie trwałości czyści też wcześniejszy efemeryczny raport rundy przed `round(consult)`). |
| `stop`, `remove` | Zatrzymanie pracy z zachowaniem roli albo usunięcie niepotrzebnego agenta po odebraniu wyniku (`remove` odmawia dla pracujących, z kolejką, wstrzymanych, czekających na dzieci, z pytaniem lub nieodebranym wynikiem, chyba że podano `force: true` na prośbę użytkownika; w zwykłej sesji przy włączonej pamięci projektu udane tury trwałych agentów zostają w pamięci projektu). |

Od 1.0 `list()` zwraca skrót. W odpowiedzi nadal są `agents`, `settings`
i `usage`. Użyj `list({"detail":true})` dla pełnych danych wszystkich
agentów albo `list({"name":"anna"})` dla jednego. Starsze `list_agents`
wciąż zwraca pełną tablicę.

`inspect({"name":"anna","section":"operations","limit":5})` pokazuje
najnowsze wpisy jako pierwsze. Domyślny limit to 5, dopuszczalne
wartości to 1–20. Podgląd wyniku może być skrócony. Imienne
`wait({"name":"anna"})` odbiera w kolejności FIFO najstarszą nieodebraną
turę tego agenta (wynik, pytanie, błąd lub limit) i potwierdza tylko tę
jedną turę; kolejne wywołania zwracają następne nieodebrane tury po kolei.
Gdy agent czeka na decyzję, treść pytania odczytasz tylko przez
`wait({"name":"anna"})`.

Przy integracji czytaj także drugi blok tekstowy odpowiedzi MCP.
Może zawierać zdarzenia, przypomnienie o kolejce i powiadomienia
o zgłoszeniach. W Groku może też zawierać stan budzenia `wake`.
W Groku `wait()` odpowiada od razu. W innych CLI czeka do 30 sekund przy dwóch pierwszych pustych
przekroczeniach czasu, potem do 90 sekund (z poszanowaniem krótszego limitu
klienta), i wraca od razu przy pierwszym zdarzeniu. `wait({"ack":[42]})`
potwierdza obsłużone zdarzenie, ale samo `ack` ani podgląd nie dostarczają
tekstu odpowiedzi lub pytania i nie oznaczają ich przeczytania. `yield_turn`
(`reason: "user_decision" | "user_requested_no_wait"`) pozwala zarządcy
zakończyć turę mimo pracujących agentów i obowiązuje do następnej prawdziwej
wiadomości użytkownika. Po odczycie pytania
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

Następna główna wersja nie ma usługi, harmonogramu ani sesji w tle.
Przed jej instalacją wykonaj kroki z [przejścia z 1.x](docs/compatibility.md#przejście-z-1x-do-200).

Parley odczytuje zapisy od 0.18.1. W obrębie głównej wersji zachowujemy
udokumentowane polecenia, nazwy narzędzi MCP, pola i ich znaczenie. Przy przejściu
z 0.19.0 sprawdź obsługę skróconego `list`, zdarzeń całego zespołu
w `wait`, kolejnych stron `inbox` i ustawienie powiadomień.

Przed zmianą wersji zatrzymaj sesje, a w 1.x także usługę i harmonogram. Zrób prywatną kopię
`~/.local/state/parley` i `~/.config/parley`. Przy powrocie do 0.19.0
użyj kopii sprzed aktualizacji. Starsza wersja nie odczyta profili
z grupami, a przy zapisie zespołu bez grup pominie m.in. kolejkę zdarzeń.

Zobacz [zasady zgodności i powrotu do 0.19.0](docs/compatibility.md)
oraz [listę zmian](CHANGELOG.md).
