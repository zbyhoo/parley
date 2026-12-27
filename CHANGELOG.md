# Zmiany w Parley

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
