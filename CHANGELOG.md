# Zmiany w Parley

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
