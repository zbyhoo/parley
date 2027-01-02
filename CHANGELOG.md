# Zmiany w Parley

## 2.10.0 (2027-01-02)

- Monitor pokazuje swoją wersję oraz wersję Parley, na której działa
  monitorowana sesja (z wyróżnieniem różnicy kolorem ostrzeżenia i `?`, gdy
  wersja sesji jest nieznana).

## 2.9.0 (2027-01-02)

- Wiadomość z innej sesji w tym samym projekcie budzi bezczynnego
  zarządcę w Claude Code, Codexie i Pi, a w Groku tylko wtedy, gdy działa
  pomocnik. `wait()` podaje liczbę niepotwierdzonych wiadomości. Po trzech
  wybudzeniach samą pocztą lub przy braku nasłuchu Parley powiadamia użytkownika.
- Monitor pokazuje czas do odnowy krótkiego i długiego okna limitu przy
  paskach w widoku zespołu i obok `↻` w widoku globalnym.
- W węższym oknie monitor układa trzy lub więcej kart limitów w dwóch
  rzędach, jeśli jest na to miejsce.
- Widok globalny podaje, którego okna dotyczy procent. Gdy widać kilka
  pul AGY, monitor pokazuje nazwy rodzin modeli, np. `agy Claude/GPT`.
- Gdy dostawca ma kilka krótkich okien, karta pokazuje to, które najbardziej
  ogranicza pracę. Gdy wyczerpało się kilka, pokazuje to, które odnowi się
  najpóźniej.
- Grok Build 2.x może prowadzić zespół przez `parley grok` albo pracować
  jako agent z modelem `grok-4.7` bez pola `effort`. Monitor i `parley quota`
  pokazują pozostały limit planu, jeśli konto go udostępnia.
- Groka można wybrać w menu `parley` i wznowić przez `parley resume ID`.
  Wyniki rozmowy w tle czekają na powrót do niej w tym samym oknie.
  Zarządca wymaga wyłączonej piaskownicy Groka. Bez powłoki poproś
  o sprawdzenie wyników w czacie. [Ustawienia Groka](README.md#grok-build).
- W trybie edycji agent Grok zapisuje bez pytania w projekcie i w katalogach
  `--add-dir`. Pod Codexem w `workspace-write` nie zapisze w tych katalogach.
  Testy i kompilacja wymagają reguły zgody albo trybu `auto`. Agent Grok
  tylko do odczytu nie używa serwerów MCP.
- Gdy agent Grok albo agent pod zarządcą Grok nie może zachować ograniczenia
  zarządcy, Parley nie uruchomi go i poda nazwę ograniczenia.
  Dotyczy to też zakazów, które Grok rozumie inaczej niż Claude Code lub Pi.
  [Lista ograniczeń](README.md#uprawnienia-i-pytania).
- Jeśli masz własny adapter `grok`, [zmień jego nazwę](docs/compatibility.md#grok-build-i-własny-adapter-grok).
- Lżejsze instrukcje zarządcy (zwięzłe podpowiedzi między turami, odpytywanie
  `models` tylko przy nieznanych lub nieaktualnych danych, panele przy
  uzasadnieniu i brak zbędnych faz przy małych zadaniach) z zachowaniem
  niezależnej kontroli zmian przez inne CLI oraz rozdziału zadań bez
  kolejkowania niezwiązanej pracy na zajętych agentach.
- Imienne `wait({"name": ...})` zwraca nieodebrane wyniki zakończonych tur agenta
  w kolejności FIFO (najstarszą jako pierwszą, po jednej na wywołanie);
  samo `ack` ani podgląd nie dostarczają tekstu odpowiedzi ani pytania i nie
  oznaczają ich odczytu.
- Dziennik nieprywatnych sesji (`parley logs`) zapisuje pomiary
  `user_handling` (`first_response`, `final`) oraz `result_delivered`
  (`delivery_delay_ms` przy pierwszym odbiorze przez imienne `wait`).

## 2.8.1 (2027-01-01)

- Paski limitów w widoku zespołu pokazują teraz, ile limitu zostało, a nie ile
  zużyto. Kreska pokazuje czas, który został do odnowy, i przesuwa się w lewo.
  Wypełnienie sięgające za kreskę oznacza, że limitu wystarczy do odnowy.
  Kończące się przed kreską oznacza, że zużywasz go za szybko.
- Kolor paska i liczby zależy od tempa. Jest spokojny, gdy limitu wystarczy do
  odnowy, nawet jeśli zostało go mało. Jest pomarańczowy, gdy zużywasz go za
  szybko, a czerwony, gdy zostało mniej niż połowa potrzebnego limitu lub nic.
  Gdy nie wiadomo, ile czasu zostało do odnowy, kolor zależy od reszty limitu:
  pomarańczowy poniżej 50%, czerwony poniżej 20%.
- Paski limitów są cieńsze, a kreska nie zakrywa już małej reszty limitu.

## 2.8.0 (2027-01-01)

- W widoku zespołu kreska na pasku limitu pokazuje, ile czasu okna już minęło.
  Dochodzi do końca paska w chwili odnowy. Wypełnienie za kreską oznacza, że
  limit zużywa się szybciej, niż płynie czas. Kreska zastępuje tekst
  „odnowa za…”. Tekst zostaje, gdy znany jest czas odnowy, ale kreski nie da się
  narysować.
- W Rex liczba pracujących agentów pojawia się po nazwie karty, np. `nazwa (⅄ 3)`.
  Przy zmianie nazwy możesz zostawić licznik w polu edycji. Po zakończeniu
  pracy zostanie sama nowa nazwa.

## 2.7.0 (2027-01-01)

- W widoku zespołu (`parley monitor ID`, `--local`, `--all`) zakładki zastąpił
  jeden ekran z kartami agentów, wykresami aktywności i limitami dostawców.
  Po aktualizacji uruchom sesje ponownie, żeby zobaczyć wykresy.
  Szczegóły agenta i liczbę tokenów znajdziesz w `parley monitor` bez opcji.
  Otwórz sesję Enterem, wybierz agenta i ponownie naciśnij Enter.
  Zapisane sesje pokaże `parley sessions`, zdarzenia `parley logs`, a zużycie
  `parley stats`. Historię przeszukasz przez `parley memory search TEKST`.
  Widok globalny i format `--once` pozostały bez zmian.
- Sesja zużywa mniej czasu procesora podczas zapisu stanu agentów.
- W Claude Code zarządca może dalej pracować samodzielnie po odebraniu wielu
  wyników. Parley liczy sygnały budzenia od ostatniej wiadomości użytkownika
  lub ostatniego postępu zarządcy, np. odebrania wyniku lub obsłużenia
  zgłoszenia. Budzenie działa też po wiadomości wpisanej w trakcie pracy,
  po `!komendzie` i gdy hooki dotrą w innej kolejności. Po Esc zarządca
  nie budzi się sam.
- W Claude Code pamięć projektu zapisuje też wiadomości dopisane w trakcie
  pracy zarządcy razem z właściwą odpowiedzią. Pomija sesje prywatne oraz
  wiadomości wysłane przy wyłączonej pamięci i odpowiedzi na nie, nawet
  gdy wiadomości czekały w kolejce do ponownego włączenia pamięci.
  Zapis wraca od następnej zwykłej wiadomości.
- W opisach wyszukiwania monitor, migawki i `parley monitor --once` pokazują
  już tylko ścieżkę lub słowo „projekt”. Nie zapisują szukanych fraz.
  Gdy nie da się bezpiecznie rozpoznać programu w poleceniu Codeksa,
  widać samo `terminal`.
- W Rex nazwa karty pokazuje teraz liczbę pracujących agentów (np. `⟳ 3`),
  także obok niebieskiej kropki nowej odpowiedzi. Wyłączysz to przez
  `PARLEY_REX_TAB=0`.
- Na obciążonym komputerze Parley ponawia zapis stanu w terminalu, żeby
  nie zostawić uciętej sekwencji sterującej.

## 2.6.0 (2026-12-31)

- Domyślna zasada zarządzania agentami dla każdego zarządcy (Claude Code, Codex,
  Pi): każde osobne zadanie dostaje nowego agenta (`spawn`) z czystym kontekstem
  i krótką nazwą od zadania (przy panelu, gdy inni agenci pracują lub mają
  zostać, również `spawn` zamiast `set_team`); `send` służy wyłącznie do
  kontynuacji wymagającej kontekstu (a przy wysyłce do bezczynnego agenta po
  kilku turach zwraca nieblokującą wskazówkę `context_hint`); opis `update`
  wyjaśnia, że zmiana modelu, `effort` lub roli nie czyści rozmowy (nową sesję
  zaczyna dopiero `clear_memory: true` albo zmiana backendu); `remove`
  domyślnie odmawia usunięcia agenta (i potomków przy `recursive`), który
  pracuje, ma kolejkę, jest wstrzymany, czeka na dzieci, ma otwarte pytanie lub
  nieodebrany wynik — chyba że podano jawne `force: true` na prośbę użytkownika
  (w zwykłej sesji przy włączonej pamięci projektu udane tury trwałych agentów
  pozostają w pamięci projektu). Zaktualizowano instrukcje MCP, opisy narzędzi,
  temat `parley help agenci` oraz `README.md`.
- W interaktywnym drzewie monitora przy każdym widocznym pracującym agencie
  zamiast nieruchomej kropki wyświetlana jest 1-komórkowa animacja braille
  (~9 kl./s, z poszanowaniem kolorów i `NO_COLOR`); klatki animacji przerysowują
  wyłącznie zmienioną komórkę bez ponownego odczytu plików stanu ani limitów,
  a pozostałe stany i odświeżanie przy braku widocznej pracy zostają bez zmian.
- Zarządca w zwykłej interaktywnej sesji (Claude Code ≥ 2.1.333 bez
  `disableAllHooks`, Codex, Pi) kończy turę od razu po zleceniu pracy zamiast
  blokować rozmowę w pętli `wait()`. Budzi go istniejący mechanizm budzenia
  (`asyncRewake`, `codex queue`, rozszerzenie Pi), a narzędzie `yield_turn`
  i wymuszane kontynuacje zostają wyłącznie jako tryb zastępczy tam, gdzie
  budzenie jest wyłączone lub niepewne (`-p`, `codex exec`, starszy Claude Code,
  `disableAllHooks` w dowolnym pliku ustawień, hooki Codeksa wyłączone opcją lub
  w `config.toml`, `--private`) i w sesjach otwartych
  przed aktualizacją. Gdy hooki nie działają mimo to (np. niezatwierdzone
  w Codexie), odpowiedzi narzędzi niosą `wait_required`.
- Wynik każdego agenta budzi zarządcę od razu, a nie dopiero po pracy całego
  zespołu. Bliskie zdarzenia (2 s) łączą się w jeden sygnał.
- Nasłuch budzenia w Claude Code trwa do 7 dni zamiast godziny.
- Spóźniony hook `Stop` zapisuje w pamięci odpowiedź swojej tury i nie zmienia
  stanu następnej tury ani rozmowy po `/clear`.
- Parley sam raportuje postęp agentów do terminala ogólnymi sekwencjami
  Program Status Protocol (OSC 7501, osobny rekord serwera `id=parley/PID`: `working`
  z liczbą pracujących agentów, `blocked` z `kind=question` przy pytaniu
  agenta, `clear` po zakończeniu pracy, `stop`, zamknięciu lub awarii serwera
  dzięki strażnikowi na zamknięcie potoku, bez treści zadań; przy pełnym
  buforze terminala ponawia zapis i nigdy nie blokuje serwera MCP), także przez
  passthrough w `tmux`. Po początku i końcu tury zarządcy powtarza rekord raz,
  bo CLI potrafi wyczyścić wszystkie rekordy okna. W Pi serwer MCP używa
  ścieżki TTY zapisanej przy starcie launchera.
- Zdarzenie, którego sygnał budzenia nie dotarł (użytkownik właśnie napisał,
  zerwane gniazdo, błąd `codex queue`, zajęte Pi, brak nowej tury przez minutę),
  wraca do kolejki i budzi zarządcę po jego następnej turze. Po ośmiu sygnałach
  bez wiadomości użytkownika Claude Code nie reaguje na kolejne, więc Parley
  zostawia zdarzenia w kolejce i wysyła zwykłe powiadomienie.

## 2.5.0 (2026-12-31)

- Dodano stan limitu `behind` (osobno dla pul AGY) przy wiarygodnym odczycie
  najdłuższego okna z `headroom <= -5` i histerezą wyjścia przy `headroom >= 0`
  lub po resecie okna (brak zapasu i nieaktualny odczyt nie wywołują `behind`).
  Stan widać w `parley quota`, `models`, `list`, monitorze oraz hookach zamiast
  mylącego `ok`.
- Dodano jednorazowe zdarzenie `quota_behind` dla zarządcy (raz na epizod,
  także gdy stan istnieje już przy starcie, bez duplikatów po restarcie i bez
  powiadomień użytkownika).
- Dodano opcjonalny parametr `quota_reason` (krótki, ogólny tekst do 200 znaków,
  bez danych prywatnych ani treści zadania) w `spawn` (także z szablonu i na
  górnym poziomie jako domyślny dla pozycji), w `set_team` (na górnym poziomie
  i w pozycjach), w `round`, `update` (przy zmianie modelu lub CLI) oraz `send`.
  Gdy dostawca jest w stanie `behind`, a inny zainstalowany dostawca ma
  `headroom >= 0` i krótkie okno `ok` (poza pulami `on_request`), wywołanie bez
  `quota_reason` niczego nie uruchamia (`set_team` atomowo) i zwraca pytanie
  `quota_choice` (`action_taken: false`) z liczbami obu stron, alternatywami od
  największego zapasu i dwiema równorzędnymi drogami; dowolny niepusty powód
  uruchamia zlecenie od razu (bez oceny ani limitu wyjątków), obejmuje też
  pierwsze zadanie agenta z `set_team`/szablonu/`update` oraz kolejkowane tury
  po `update`, i trafia do dziennika (w `--private` tylko jako `true`), `list`
  i szczegółów monitora. Bez alternatywy zlecenie rusza normalnie z `quota_note`;
  trwające tury, delegacja w przyjętej turze (dziedziczy powód rodzica),
  odpowiedź użytkownika na pytanie agenta, `stop`, wznowienia i zadania w kolejce
  nie pytają o powód.
- Poprawiono wykrywanie napiętego krótkiego okna (`tight`) i kolejność
  `alternatives`: przy zapasie okna względem czasu (`remaining% >= % czasu`)
  krótki skok zużycia nie daje fałszywego `tight` (wymagany trwały spadek co
  najmniej 10 pkt w co najmniej 5 min potwierdzony najnowszym odczytem; stan
  znika po nowszym odczycie, który go nie potwierdza), a dostawca `behind`
  nigdy nie wyprzedza w `alternatives` dostawcy z dodatnim zapasem tygodniowym
  i w tekstach zdarzeń jest oznaczany jako zużywany za szybko albo pomijany, gdy
  dostępny jest inny.
- Skrócono `QUOTA_GUIDE` i przeniesiono je na początek instrukcji MCP (zaraz po
  `ROLE` i `request`, w pierwszych 2 KB razem z zasadą czekania, z odczytami
  limitów na końcu), żeby Claude Code nie ucinał zasad.

## 2.4.0 (2026-12-30)

- Agent Codex przy automatycznej ocenie zgód dostaje instrukcję, by od razu
  prosić o wyjście z piaskownicy m.in. dla kompilacji, testów, sieci,
  symulatorów i zapisu w `.git`. Uwzględnia bieżącą politykę zgód zarządcy.
- W planie Claude Code agent Claude Code pracuje w natywnym trybie `plan`
  z regułami projektu. Pod zarządcą Codex tylko do odczytu oraz Pi w trybie
  `plan` agent Claude Code działa bez powłoki, MCP i hooków projektu
  (`disableAllHooks: true`, z zachowaniem reguł `deny` projektu), a pod
  Codexem read-only agent Codex ma powłokę bez sieci.
- Pod zarządcą Claude Code lub Pi w zwykłym trybie z pytaniami (`ask`) agent
  Codex działa w piaskownicy `read-only` (bez `--add-dir`), z komunikatem
  w `list`, dzięki czemu nie edytuje projektu ani dodatkowych katalogów bez
  zgody.
- Dziennik zespołu zapisuje odmowy z nazwą agenta, CLI, trybem i narzędziem
  bez argumentów. Parley rozpoznaje odrzucone zmiany plików Codexa bez
  mylenia zwykłych błędów zapisu (`file_change` bez odmowy w stderr) z odmową
  uprawnień.
- Opcja `--agent` i nieznane opcje startowe zarządcy wypisują przy starcie
  jedno ostrzeżenie, że dotyczą tylko zarządcy.
- Pod Codexem z wyłączonym zapisem w `/tmp` lub `$TMPDIR`
  (`sandbox_workspace_write.exclude_slash_tmp` / `exclude_tmpdir_env_var`)
  Parley nie dodaje odpowiednich reguł `write_file(...)` dla agenta AGY.

- Agent AGY w trybie `auto` (wszyscy zarządcy) oraz w trybie edycji pod
  Codexem (`workspace-write`) i Pi dostaje sesyjne `--settings` z regułami
  `write_file(...)` wyłącznie dla rozpoznanych systemowych katalogów
  tymczasowych (`/tmp`, `/var/tmp` oraz macOS `/var/folders/.../T` po
  kanonikalizacji), z zachowaniem zakazów zarządcy oraz reguł użytkownika
  z `~/.gemini/antigravity-cli/settings.json` (bez modyfikowania plików
  ustawień i bez dodawania `/tmp` jako zaufanego workspace). Jeśli plik
  ustawień AGY użytkownika istnieje, ale nie da się go odczytać, przekracza
  256 KiB lub zawiera błędny JSON, Parley odmawia uruchomienia agenta
  z czytelnym błędem zamiast gubić zakazy użytkownika. Pod Codexem
  `workspace-write` dostaje też `--sandbox` i `toolPermission: proceed-in-sandbox`
  (Pi w trybie edycji nie ma powłoki, więc bez zmian). Tryby `plan` /
  `read-only`, `ask` oraz `acceptEdits` pod Claude nie dostają dodatkowego
  zapisu w katalogach tymczasowych.
- W trybie `ask` (`manual`/`default`/`untrusted`) agent AGY dostaje
  `permissions.ask: ["write_file(*)"]`, dzięki czemu zapis plików w projekcie
  nie przechodzi już bez zgody. Zakaz samego `Edit` u zarządcy blokuje teraz
  `write_file(*)` w AGY (i ostrzega w `own_cli_only`), a zakaz `WebSearch`
  wypisuje ostrzeżenie, że `agy` nie umie wyegzekwować blokady `search_web`.
- Automatyczne wznowienie tej samej sesji `agy` (`--conversation`) po
  przerwaniu tury przez nieobsłużoną prośbę `Ask` lub odmowę recenzenta
  (do 2 razy na zadanie, 1 w `ask`; każda zmiana trybu lub uprawnień zarządcy
  anuluje wznowienie; z pełnym rozliczeniem tokenów i czasu logicznej tury
  oraz z zachowaniem odmowy w dzienniku i wyniku bez podwójnych zdarzeń
  i bez obchodzenia odmowy).
- Katalogi `--add-dir` zarządcy (Claude Code, Codex) są przekazywane także
  agentom pozostałych obsługiwanych CLI (`agy`, `claude`, `codex`) poza
  trybem tylko do odczytu.
- Instrukcja AGY w trybie `auto` obejmuje teraz również zapisy `git` (`add`,
  `commit`, `checkout`, `worktree`), symulatory, urządzenia i przeglądarkę,
  zalecenie nieczytania `.env` bez potrzeby oraz obejście nadpisywania
  istniejących plików spoza git, projektu, `--add-dir` i katalogów
  tymczasowych przez `run_command` z `BypassSandbox: true` (pod oceną trybu
  `auto`).

## 2.3.0 (2026-12-30)

- Hooki (Claude Code, Codex, rozszerzenie Pi), uruchamianie serwera MCP,
  panel monitora Herdr oraz pomocniki w tle (`refresh-quota`, `memory index`)
  używają w działającej sesji najpierw rozwiązanej (`canonical`) ścieżki binarki,
  która uruchomiła sesję (np. `Cellar/<wersja>`), a stałego dowiązania dopiero,
  gdy tamtej już nie ma (np. po `brew cleanup`). Chroni to otwarte sesje przed
  oknem `brew upgrade` i wyścigiem między `-x` a `exec`, zachowując zgodność
  wersji hooków z serwerem; nowe sesje i `parley resume` używają nowej wersji.
  Gdy brakuje obu ścieżek, hooki egzekwujące reguły (`SessionStart`,
  `UserPromptSubmit`, `PreToolUse`) blokują kodem `2` (a w Pi blokują `tool_call`
  przy nieudanej zmianie trybu), pozostałe kończą się kodem `0`.
- **Utrzymanie tury zarządcy podczas pracy agentów (domyślnie, także w `--private`):**
  Parley decyduje w synchronicznym hooku `Stop` (Claude Code, Codex) oraz
  `agent_before_settle` (Pi), czy tura zarządcy ma pozostać otwarta, dopóki
  agenci pracują lub mają zadania w kolejce (bez obchodzenia terminala).
  W Claude Code `asyncRewake` zostaje drugim handlerem `Stop` zsynchronizowanym
  generacją tury (jedno zamknięcie pamięci i jedno powiadomienie w obu
  kolejnościach). Tura zawsze kończy się przy pytaniu agenta, braku aktywnej
  pracy, `yield_turn`, `Esc` (`Interrupt`), błędzie modelu (`StopFailure` /
  `outcome !== "completed"`), martwym/zawieszonym serwerze MCP (heartbeat),
  zmianie rozmowy albo po 2 zignorowanych kontynuacjach bez `wait()`.
  Claude Code pokazuje to jako zwykłą wskazówkę hooka, nie jako błąd.
- Dodano narzędzie MCP `yield_turn(reason: "user_decision" | "user_requested_no_wait")`
  wyłącznie dla zarządcy, ważne do następnej prawdziwej wiadomości użytkownika
  (sygnał budzenia nie unieważnia go).
- Adaptacyjny czas `wait()` bez wyniku: 30 s dla dwóch pierwszych pustych
  przekroczeń czasu, następnie 90 s (nigdy powyżej 90 s; każde zdarzenie kończy
  `wait()` od razu, a nowa wiadomość użytkownika lub wynik resetują do 30 s).
  Domyślny timeout klienta MCP w Codexie (`tool_timeout_sec`) i Pi (`timeout`)
  podniesiono do 120 s z poszanowaniem krótszego limitu użytkownika.
- **Uwaga dla Codexa:** po tej aktualizacji (nowy hook `Interrupt` oraz format
  polecenia hooków dla instalacji z dowiązania, np. Homebrew) Codex jednorazowo
  poprosi o ponowne zatwierdzenie hooków przez `/hooks`, a do tego czasu je
  pomija. Kolejne aktualizacje nie zmieniają już treści polecenia hooka i nie
  wymagają ponownego zatwierdzania.

## 2.2.1 (2026-12-30)

- Naprawiono wyścig przy powrocie do wcześniejszej rozmowy w tym samym oknie
  (Codex/Pi): nowy serwer MCP przejmujący zespół bezpośrednio przy starcie
  przejmuje stan powiadomień okna (`take_back`), a ponowne przekazanie
  nieogłoszonego pytania nie gubi go — bez duplikowania ani utraty powiadomień.
- Agentom AGY w trybie `auto` (także po wznowieniu i przełączeniu trybu
  zarządcy) Parley dodaje w instrukcji wskazówkę, by testy, kompilacje oraz
  polecenia wymagające sieci, lokalnych połączeń/gniazd, informacji o procesach
  lub plików poza projektem uruchamiały poza piaskownicą terminala
  (`BypassSandbox: true`, pod oceną trybu `auto`, bez obchodzenia odmów
  i bez zmiany flag CLI).

## 2.2.0 (2026-12-30)

- `headroom` jest liczony z najdłuższego okna (powyżej 24 h), dzięki czemu
  świeże lub nieużywane okno 5 h nie zasłania zapasu tygodniowego (nieużywane
  długie okno ma zapas `0`, a brak lub odnowienie długiego okna daje `null`).
- Krótkie okna (do 24 h) działają jako osobna bramka `short_window` (`ok`,
  `tight`, `low`, `exhausted`, `unknown`), oceniana na czas pomiaru wraz
  z prognozą tempa zużycia (średniego i nagłego spadku między odczytami).
  Lista `alternatives` ustawia dostawców z `ok`/brakiem krótkiego okna przed
  `unknown` i `tight`, a dopiero wewnątrz według `headroom`.
- Nazwane pule AGY spoza Gemini otrzymują `on_request: true`, nie trafiają do
  `alternatives` i są używane tylko na wyraźną prośbę użytkownika; domyślnym
  wyborem z AGY (do implementacji, badań i przeglądu) jest Gemini.
- Gdy działający lub czekający w kolejce agent korzysta z puli, której krótkie
  okno weszło w `tight`, zarządca dostaje jednorazowe zdarzenie `quota_tight`
  na okno (bez powiadamiania użytkownika), a odświeżanie aktywnych pul AGY
  i Codexa przy `tight`, ≤ 60% lub co najmniej 2 działających agentach na puli
  z krótkim oknem przyspiesza do 60 sekund.

## 2.1.0 (2026-12-28)

- `parley sessions` pokazuje czas ostatniej aktywności, temat rozmowy z CLI
  zarządcy, CLI, ID i agentów. Ostatnio używane sesje są na górze, a otwarte
  w innym oknie mają znak ●. Samo otwarcie sesji nie zmienia jej miejsca.
  Zamiast tematu sesji prywatnej widać słowo „prywatna”.
- `parley resume` bez ID pokazuje w terminalu tę samą listę. Sesję wybierasz
  strzałkami lub numerem i otwierasz przez Enter. Jedyna sesja otwiera się od
  razu. Bez terminala nadal otwiera się najnowsza.

## 2.0.0 (2026-12-28)

- **Zmiana łamiąca zgodność.** Usunięto usługę, jej MCP, `parley wait`,
  harmonogram i sesje w tle oparte na GNU Screen. Przed wymianą programu
  [wyłącz autostart](docs/compatibility.md). Zapisane zespoły wznowisz przez
  `parley resume ID`. Nadal działają powiadomienia, budzenie zarządcy
  i zespołowe `wait()`.
- Zarządca porównuje dostawców według zapasu względem czasu do odnowienia
  limitu (`headroom`), a nie samego pozostałego procentu. Skrót limitów
  pokazuje wszystkie okna, w Claude także tygodniowe. Według niego jest też
  ułożona lista `alternatives`.
- Pule AGY mają osobne limity, statusy i ostrzeżenia. W odpowiedziach MCP
  `quota.agy` zawiera listę `pools` zamiast jednego wspólnego wiersza,
  a agent AGY jest oceniany według puli swojego modelu.
- Po odnowieniu okna Codex i AGY nie pokazują już dawnego zużycia.
- Agenci mają zawsze prawa zarządcy, także w innym CLI. Zarządca w trybie
  `auto` daje agentom odpowiednik `auto`, pełny dostęp daje pełny dostęp,
  a zwykły tryb daje zwykły tryb. Przełączenie trybu działa od następnej
  tury agenta.
- Zniknęły pola `permissions` i `team_permissions`. Dawne wywołania działają,
  ale nie ograniczają agentów. Zespoły i szablony zapisane z `read-only`
  dostają prawa zarządcy.
- Zarządca w trybie tylko do odczytu nie odbiera już agentom sieci
  i wyszukiwania. Zapis pozostaje zablokowany.
- Każde zablokowane narzędzie agenta daje osobne zdarzenie, a zarządca od
  razu podaje jego nazwę. Dotyczy to też odrzuconych poleceń Codexa i Pi.
- Pi zgłasza tryb rozszerzenia `pi-permission-modes`, więc agenci mają go
  również po zmianie w trakcie rozmowy.
- Gdy Parley nie odczyta opcji startowych, podaje błąd zamiast po cichu
  ograniczać agentów do odczytu. Aktualizacja Parley przy otwartym oknie
  nie powoduje już tego problemu.
- Agent Antigravity zapisuje pliki także w projekcie otwartym przez dowiązanie
  symboliczne.

## 1.2.0 (2026-12-28)

- Parley powiadamia raz po zakończeniu pracy zespołu lub gdy potrzebna
  jest uwaga użytkownika i nie można obudzić zarządcy. W trakcie tury
  zarządcy, także w `wait()`, wyniki i problemy agentów pozostają w czacie.
  Wiadomości między agentami i zespołami nie wywołują osobnych powiadomień.

- Parley dopasowuje powiadomienia do terminala lub multipleksera sesji,
  także w Herdr, tmux, Zellij i GNU Screen. Po chwilowym błędzie ponawia próbę
  w tle bez przekierowania na pulpit. Testy wyciszają powiadomienia
  w swoich profilach tymczasowych.
- Powiadomienia z odłączonego GNU Screen, harmonogramu w Screen
  i niewidocznego panelu tmux trafiają na pulpit. Pozostałe po innym
  terminalu zmienne `STY`, `TMUX` i Herdr nie zmieniają już kanału.
- Powiadomienia wracają po 10 minutach bez aktywności zarządcy, gdy CLI
  nie zgłosi końca tury. Otwarte pytanie i wstrzymani agenci nie ukrywają
  innych powiadomień.
- Po `/clear` i `/new` pytanie poprzedniego zespołu daje powiadomienie,
  a koniec jego pracy wchodzi we wspólne powiadomienie z `parley resume ID`.
  Działa to też w Pi i dla pytań odebranych, ale nieprzedstawionych przez
  zarządcę. Powrót do zespołu nie powtarza powiadomienia.

- Po `/clear` w Claude Code i `/new` w Codexie lub Pi nowa rozmowa
  dostaje pusty zespół w tym samym oknie. Parley pokazuje ID poprzedniego
  zespołu z agentami. Rozpoczęte tury kończą się w starym zespole.
  Pi czeka na ich zakończenie do minuty, potem anuluje zmianę rozmowy.
  `/resume` do innej rozmowy otwiera jej własny zespół. Gdy to niemożliwe,
  Parley podaje powód i nie blokuje wiadomości.
  Nowy zespół ma uprawnienia z uruchomienia okna.
- Zamknięcie okna w trakcie kończenia starych tur zapisuje ich stan
  i zatrzymuje agentów. Dotyczy to też wyjścia z Pi.
- Agent, który wolno reaguje na zatrzymanie, nie zostaje już w tle, gdy CLI
  od razu zabije serwer Parley, np. po zamknięciu terminala w trakcie tury.
- Agenci uruchomieni w Codexie przed zatwierdzeniem hooków zostają w swojej
  rozmowie. Tura zakończona tuż przed zamknięciem zachowuje wynik.
- Zmiana rozmowy zawsze zwalnia zakończony zespół, więc możesz otworzyć go
  w innym oknie, a dwa okna mogą zamienić się rozmowami. Pi podłącza zespół
  sam, gdy zwolni go inne okno.
- `parley resume ID` mówi wprost, że agenci zespołu kończą jeszcze pracę.

- Każda komenda i podkomenda ma opis w `parley help KOMENDA` i `--help`:
  składnia, wartości domyślne, zasięg, przykłady, błędy i kto może ją
  wykonać. `parley help --json` podaje to samo w wersjonowanym formacie.
  Pomoc niczego nie uruchamia ani nie zapisuje. Nieznana komenda podpowiada
  najbliższą nazwę.
- `parley codex --help`, `parley claude --help` i `parley pi --help`
  pokazują opcje Parley. Pomoc samego CLI wywołasz bez `parley`,
  np. `claude --help`.

## 1.1.0 (2026-12-28)

- Agenci w `workspace-write` korzystają z powłoki, MCP, rozszerzeń i reguł
  uprawnień swojego CLI. W `read-only` MCP pozostaje niedostępne.
  Zarządca widzi nazwy skonfigurowanych serwerów i wskazówki po odmowie.
  Agenci tego samego CLI dziedziczą tryb uprawnień i katalogi `--add-dir`.
  Opcja `--team-write` nie znosi już ograniczeń `plan` i `read-only`.

- Zarządca widzi projekty znane Parley także po zakończeniu sesji. Pierwsze
  zgłoszenie na Twoje polecenie łączy projekty automatycznie. Sesje
  `--private` pozostają niewidoczne dla innych projektów.
- `parley requests block KLUCZ` blokuje cały projekt do `unblock KLUCZ`.
  `unlink KLUCZ` blokuje jedną parę do ponownego `link KATALOG`.
  Blokady zmieniasz wyłącznie w swoim terminalu.
- Zarządca bierze pod uwagę Claude także przy starszym odczycie limitu.
  Taki Claude może trafić do `alternatives`, zawsze z procentem i wiekiem
  pomiaru w nowym polu `estimates`. Odnowione okno nie ukrywa pozostałych,
  a nieznany limit nie jest traktowany jak pełny.
  Parley pobiera też limit Claude z API Anthropic, najwyżej co 5 minut.
  Korzysta z logowania Claude Code tylko do odczytu. Na macOS uruchom raz
  `parley quota` w swoim terminalu, aby zezwolić na odczyt w tle.

## 1.0.1 (2026-12-27)

- Monitor pokazuje agentów w zwykłym drzewie rodzic–dziecko bez nagłówków grup.
- Zarządca dostaje limity przed doborem zespołu. Mały zapas lub wyczerpanie limitu może obudzić czat. Zarządca kieruje nową pracę do dostawcy z większym zapasem, respektując wybór użytkownika, prywatność i koszt.
- Zarządca ponawia `wait()` w tej samej turze, dopóki czeka na potrzebne wyniki. Jedno oczekiwanie trwa do 30 sekund.
- Powiadomienia sesji w Rex trafiają do jej panelu, dzięki czemu kliknięcie może przywrócić właściwą kartę.
- Agenci nie dziedziczą identyfikatora panelu zarządcy w Rex.

## 1.0.0 (2026-12-27)

- Zarządca dostaje wyniki, pytania i ostrzeżenia całego zespołu. Parley
  może obudzić bezczynną sesję Claude Code, Codexa lub Pi.
  W Claude Code nasłuch trwa około godziny od zakończenia tury zarządcy.
- `list` domyślnie zwraca skrót. Pełne dane są dostępne przez `detail: true`.
  `inspect` pokazuje operacje, tury i ostatni wynik. `inbox` zwraca do
  10 wiadomości i liczbę pozostałych w polu `remaining`.
- Błąd zapisu zespołu nie przerywa pracy. Po wznowieniu zespołu brak
  adaptera wyłącza tylko role, które go używały.
- Monitor pokazuje grupy agentów, pytania, błędy i limity z `parley quota`.
  Przy `--once` lub przekierowaniu wyjścia pomija prywatne sesje.
- Połączone projekty mogą przyjmować zgłoszenia wysyłane na polecenie
  użytkownika. Sesje `--private` są wyłączone z tej wymiany.
- Usługa zachowuje pytania po restarcie i podaje przyczyny odmów.
  Harmonogram zachowuje poprzednią odpowiedź.
- Domyślnie tylko zwykłe sesje przypominają o nieodebranym zdarzeniu
  po 60 sekundach od jego wystąpienia, także po zakończeniu nasłuchu.
  `notify on` powiadamia od razu we wszystkich sesjach. W sesjach
  prywatnych i w usłudze pomija nazwy projektu i agenta. `notify off` wyłącza
  powiadomienia.
- Agenci Codex pracują bez serwerów MCP użytkownika. Statystyki MCP
  pomijają prywatne tury i wpisy o nieznanej widoczności.
- [Zgodność 1.x](docs/compatibility.md) obejmuje odczyt zapisów od 0.18.1
  i ochronę danych zapisanych w nowszym, nieobsługiwanym formacie.
