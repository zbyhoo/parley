# Zmiany w Parley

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
