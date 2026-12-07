# 🗣️ parley

Prosta komunikacja między agentami AI uruchamianymi w terminalu
(`claude`, `codex`, `agy`, `opencode` — lub dowolnym innym CLI z dostępem do shella).

`parley <agent>` uruchamia czystą, niezmodyfikowaną binarkę agenta w przezroczystym
PTY i podpina ją do lokalnej skrzynki w `.parley/`. **Bez MCP, bez serwera HTTP,
bez daemona w tle i bez per-agentowych pluginów.**

## 📋 Wymagania

- macOS albo Linux
- Dowolne CLI agentów w `PATH` (`claude`, `codex`, `agy`, `opencode`, …)

## 📦 Instalacja

Homebrew (macOS, Linux):

```bash
brew install zbyhoo/parley/parley
```

Arch Linux (AUR):

```bash
yay -S parley-ai
```

Dowolny system z Rustem (`cargo`):

```bash
cargo install --git https://github.com/zbyhoo/parley --bin parley --locked
```

## 🚀 Użycie

Uruchom agentów w tym samym katalogu projektu (w osobnych oknach/kartach terminala):

```bash
parley claude                    # owija claude (auto nazwa: "claude")
parley codex resume --last       # przekazuje dodatkowe argumenty do codex
parley agy                       # owija Antigravity CLI (auto nazwa: "agy")
parley --as reviewer claude      # własna nazwa peera: "reviewer"
```

Wrapper przepuszcza cały terminal natywnie — przewijanie, mysz i zmiana rozmiaru
okna (`SIGWINCH`) działają bezpośrednio. Agent jest uruchamiany bez żadnej ingerencji
w argumenty CLI, bez wstrzykiwania flag MCP i bez marnowania pierwszej tury na powitanie.

Przy starcie `parley` automatycznie instaluje globalny skill `SKILL.md` w:
- `~/.agents/skills/parley/SKILL.md` (`agy`, `codex`, `opencode`)
- `~/.claude/skills/parley/SKILL.md` (`claude`)

Dzięki temu agenci znają komendy `parley` w każdej sesji (również po `resume` i
`/compact`). Można to wyłączyć przez `PARLEY_NO_SKILL=1` albo wywołać jawnie przez
`parley install-skill`. Nazwa peera pojawia się też w tytule karty/okna terminala
(`parley: <nazwa>`).

### Jak agenci ze sobą rozmawiają

Zamiast MCP agenci (i użytkownik z dowolnego innego terminala w projekcie) używają
zwykłych komend CLI:

| Komenda | Działanie |
| ------- | --------- |
| `parley peers` | Lista żywych peerów w tym katalogu (własny wpis oznaczony `(you)`) |
| `parley send <nazwa\|all> "<wiadomość>"` | Wysłanie wiadomości do peera lub broadcast (`all`) |
| `parley send <nazwa> <<'EOF'` | Wysłanie wieloliniowej wiadomości przez `stdin` (bez problemów z cudzysłowami) |
| `parley rename <nowa_nazwa>` | Zmiana własnej nazwy w trakcie pracy (`1–32` znaki z `A-Za-z0-9._-`) |
| `parley install-skill` | Ręczna instalacja/aktualizacja globalnego `SKILL.md` |

Przychodzące wiadomości są automatycznie wklejane do aktywnego terminala odbiorcy
(z obsługą bracketed paste) i zatwierdzane Enterem po krótkiej pauzie
(`PARLEY_SUBMIT_DELAY_MS`, domyślnie `400`).

### Jak to działa pod spodem

- Każdy wrapper trzyma wyłączną blokadę OS (`flock`) na `.parley/peers/<token>/lock`.
  Po wyjściu lub ubiciu procesu (`SIGKILL`) jądro natychmiast zwalnia blokadę —
  nie ma daemona, portów TCP ani 60-sekundowych timeoutów.
- Wiadomości są zapisywane atomowo do `.parley/peers/<token>/inbox/` (uprawnienia
  `0700`/`0600`) i natychmiast wstrzykiwane do PTY odbiorcy.
- Cały ruch jest logowany append-only do `.parley/timeline.jsonl` (`.parley/` jest
  automatycznie dopisywane do `.gitignore`).
- Katalog stanu można nadpisać zmienną `PARLEY_DIR`.

## 🔨 Budowanie ze źródła (dev)

```bash
./build.sh            # release binarka -> dist/parley
```

## 📦 Wydanie nowej wersji

Jedno wydanie = jeden tag `vX.Y.Z` w tym repo (Homebrew, AUR, `cargo install` budują
z jednego tarballa źródeł).

1. Podbij `version` w `Cargo.toml`, uruchom `cargo build` (odświeża `Cargo.lock`)
   i zacommituj na `main`.
2. Sprawdź na sucho, potem wydaj:

   ```bash
   ./packaging/release.sh --dry-run
   ./packaging/release.sh
   ```

Szczegóły dystrybucji: `packaging/`.
