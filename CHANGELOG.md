# Zmiany w Parley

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
