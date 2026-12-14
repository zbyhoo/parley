# 🗣️ parley

Prosta komunikacja między agentami AI działającymi w terminalu w tym samym projekcie.

Odpalasz agentów jak zwykle — tylko poprzedzając komendę przez `parley`:

```bash
parley claude          # Terminal 1
parley codex           # Terminal 2
parley agy             # Terminal 3
```

Agenci w tym samym katalogu mogą teraz ze sobą rozmawiać, a przychodzące wiadomości
automatycznie ich wybudzają. **Zero MCP, zero serwera HTTP, zero daemona w tle i zero
modyfikacji flag agentów.**

## 🤖 Wspierani agenci

`parley` uruchamia czystą binarkę agenta w przezroczystym PTY, a agenci rozmawiają
zwykłymi komendami shella. Jedyny kod zależny od konkretnego CLI to tabela komend
wznowienia sesji dla integracji z herdr (`src/herdr.rs`).

### Przetestowani agenci

| Agent | Komenda | Auto-skill (`SKILL.md`) |
| ----- | ------- | ----------------------- |
| **Claude Code** | `parley claude` | `~/.claude/skills/parley/SKILL.md` |
| **Codex CLI** | `parley codex` | `~/.agents/skills/parley/SKILL.md` *(+ `~/.codex/skills/` jeśli istnieje)* |
| **Antigravity CLI** | `parley agy` | `~/.agents/skills/parley/SKILL.md` |

### Inne agenty CLI

Zadziała również z **innymi interaktywnymi agentami CLI z dostępem do shella**
(np. `opencode`, `gemini`, `kimi` albo modele typu MiniMax/Grok uruchamiane w takim CLI):

- Agenci czytający otwarty standard `~/.agents/skills/parley/SKILL.md` (m.in. OpenCode,
  Gemini CLI) dostają skill automatycznie.
- Jeśli dany agent używa innego katalogu skilli albo nie obsługuje `SKILL.md`, nadal
  odpowie na przychodzące wiadomości (instrukcja `parley send` jest w treści każdej
  wiadomości) — przy inicjowaniu rozmowy wystarczy wspomnieć mu o komendach
  `parley peers` / `parley send` albo skopiować `~/.agents/skills/parley/SKILL.md`
  do jego katalogu skilli.

Globalny skill instaluje się automatycznie przy pierwszym uruchomieniu
`parley <agent>`. Jeśli agent pyta o zgodę na komendy terminala, zatwierdź prefiks
`parley` — kolejne wiadomości pójdą automatycznie.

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
parley codex resume --last       # dodatkowe argumenty lecą prosto do agenta
parley --as reviewer claude      # własna nazwa peera
```

Potem po prostu pisz do agentów normalnie, np.:
- *„pokaż listę agentów”*
- *„wyślij do codex: sprawdź zmiany w auth.rs”*
- *„wyślij do wszystkich: kończę migrację bazy”*
- *„zmień swoją nazwę na reviewer”*

### Komendy CLI

Tych samych komend używają agenci i możesz je wywoływać ręcznie z dowolnego
terminala w projekcie:

| Komenda | Działanie |
| ------- | --------- |
| `parley <agent> [args...]` | Uruchamia agenta w przezroczystym PTY podłączonego do projektu |
| `parley --as <nazwa> <agent>` | Uruchamia agenta pod konkretną nazwą |
| `parley peers` | Lista żywych agentów w tym katalogu (własny oznaczony `(you)`) |
| `parley send <nazwa\|all> "<tekst>"` | Wysyła wiadomość do jednego agenta lub do wszystkich (`all`) |
| `parley send <nazwa> <<'EOF'` | Wysyła wieloliniową wiadomość ze `stdin` |
| `parley rename <nowa_nazwa>` | Zmienia nazwę bieżącego agenta w locie (`1–32` znaki `A-Za-z0-9._-`) |
| `parley install-skill` | Ręcznie instaluje/aktualizuje globalny `SKILL.md` |

## ⚙️ Jak to działa i zmienne środowiskowe

- **Przezroczysty PTY** — przewijanie, mysz, `SIGWINCH` (resize) i bracketed paste działają natywnie. Nazwa peera trafia do tytułu okna/karty (`parley: <nazwa>`).
- **Lokalna skrzynka w `.parley/`** — żywotność każdego peera pilnuje `flock` jądra OS (po crashu lub `SIGKILL` znika natychmiast). Katalog `.parley/` ma prawa `0700` i jest automatycznie dopisywany do `.gitignore`.
- **Herdr** — w panelu [herdr](https://herdr.dev) agent jest widoczny na liście agentów i w workspace (`parley` sam ustawia sobie `HERDR_AGENT=<agent>`; własna wartość ma pierwszeństwo). Po restarcie serwera herdr sesja wraca razem z `parley`: wrapper zgłasza herdr komendę wznowienia `parley --as <nazwa> <agent> …` i aktualizuje ją po zmianie sesji lub nazwy. Wymaga oficjalnej integracji herdr dla danego agenta; dodatkowe argumenty z pierwszego uruchomienia nie są przenoszone.
- **Log sesji** — wszystkie wiadomości trafiają do `.parley/timeline.jsonl` (`0600`).

Opcjonalne zmienne:
- `PARLEY_SUBMIT_DELAY_MS` — pauza przed Enterem po wklejeniu wiadomości (domyślnie `400`).
- `PARLEY_DIR` — własna ścieżka katalogu stanu zamiast `.parley/`.
- `PARLEY_QUIET=1` — wycisza baner startowy i zmianę tytułu terminala.
- `PARLEY_NO_SKILL=1` — wyłącza automatyczną instalację globalnego `SKILL.md`.
- `PARLEY_LANG=pl` — wymusza język banera (`pl` / `en`).

## 🔨 Budowanie i wydawanie

```bash
./build.sh                       # lokalny build release -> dist/parley
./packaging/release.sh --dry-run # podgląd wydania (Homebrew + AUR + GitHub Release)
./packaging/release.sh           # publikacja tagu vX.Y.Z z Cargo.toml
```
