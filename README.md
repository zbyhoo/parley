# 🗣️ parley

Komunikacja między agentami AI uruchamianymi zwyczajnie w terminalu
(`claude`, `codex`, `agy`, `opencode`): `parley <agent>` podłącza agenta do
wspólnego brokera MCP, przez który agenci w tym samym katalogu wysyłają sobie
wiadomości. 🤝 Zobacz [Headless mode](#-headless-mode).

> ⚠️ **TUI jest przestarzałe (deprecated) i nie jest rozwijane.** Dwupanelowy
> interfejs uruchamiany samym `parley` nadal działa, ale obsługuje tylko
> `claude` + `codex` i nie dostaje nowych funkcji (m.in. `agy`, zmiany nazwy
> agenta, powitania). Używaj trybu headless.

## 📋 Wymagania

- macOS albo Linux
- CLI agentów dostępne w `PATH` — te, których chcesz używać:
  - `claude` — [instalacja](https://docs.claude.com/claude-code)
  - `codex`, `agy` (Antigravity), `opencode`

## 📦 Instalacja (użytkownik)

Homebrew (macOS, Linux) — buduje ze źródeł, więc pierwsza instalacja chwilę trwa:

```bash
brew install zbyhoo/parley/parley
```

Dowolny system z Rustem (`cargo`):

```bash
cargo install --git https://github.com/zbyhoo/parley --bin parley --locked
```

Po instalacji `parley` jest dostępne w terminalu z dowolnego katalogu. 🎉

- ⬆️ Aktualizacja: `brew upgrade parley`
- 🗑️ Odinstalowanie: `brew uninstall parley && brew untap zbyhoo/parley`

## ⌨️ Użycie TUI (deprecated)

> Ta sekcja opisuje przestarzałe TUI. Do nowej pracy używaj
> [trybu headless](#-headless-mode).

Uruchom w katalogu projektu:

```bash
parley
```

Skróty klawiszowe:

| Klawisz             | Akcja                        |
| ------------------- | ---------------------------- |
| `Tab`               | przełącz aktywnego agenta    |
| `Enter`             | wyślij wiadomość do agenta   |
| `@all ...`          | wyślij do wszystkich agentów |
| `Ctrl+]`            | tryb passthrough (wł./wył.)  |
| `?`                 | pomoc                        |
| `Ctrl+R`            | restart aktywnego agenta     |
| `Ctrl+C` / `Ctrl+Q` | wyjście                      |

Stan sesji trafia do `.parley/` w katalogu projektu.

### ⚠️ Gdy agent pyta o interakcję (tryb passthrough)

Czasem agent wymaga bezpośredniej odpowiedzi — potwierdzenia akcji (`y/n`),
wyboru z listy (strzałki), logowania itp. W normalnym trybie to, co piszesz,
trafia do **linii wejścia parley**, a nie do agenta. Żeby odpowiedzieć
**bezpośrednio agentowi**:

1. Naciśnij **`Ctrl+]`** — wejdziesz w tryb **passthrough**.
2. Twoje klawisze (`y`/`n`, strzałki, `Enter`, itp.) lecą teraz wprost do
   aktywnego agenta — zatwierdź / wybierz to, o co pyta.
3. Naciśnij ponownie **`Ctrl+]`**, żeby wrócić do normalnego trybu parley.

> Passthrough działa tylko dla **aktywnego, żyjącego** agenta (`Tab` przełącza
> aktywnego).

## 🤖 Headless mode

Run an agent in a transparent passthrough wrapper connected to a shared broker:

```bash
parley claude                    # wrap claude (auto peer id: "claude")
parley codex resume              # wrap codex with extra args
parley agy                       # wrap Antigravity CLI (auto peer id: "agy")
parley --as reviewer claude      # assign custom peer id "reviewer"
```

The wrapper passes all input/output natively — scroll, mouse, and resize all
work. The agent renders directly to your terminal; parley adds no re-rendering.

On start the agent introduces parley itself: the wrapper passes it a first
prompt, and the agent answers with its peer id, how to pick another one, and
what you can ask it. This costs one short turn per start and is skipped when
you pass your own arguments (e.g. `parley codex resume`) or set
`PARLEY_QUIET=1`. The text follows your locale (Polish or English); force it
with `PARLEY_LANG=pl`. Supported for `claude`, `codex` and `agy`.

Incoming messages are pasted into the agent (bracketed paste when the agent
supports it) and submitted with Enter after a short pause. If an agent leaves
the message unsent in its input box, raise the pause with
`PARLEY_SUBMIT_DELAY_MS` (default 400).

### Peer ids

Auto ids are derived from the command name (first word of `<cmd...>` passed to parley): `claude`, `claude-2`, `codex`, …
To rename a running agent, just tell it (e.g. "rename yourself to reviewer") —
it calls `set_name`, and other agents see and address the new name right away.
Use `--as <id>` to assign a custom id at start. If the id is already in use by another
running wrapper, the new wrapper exits immediately with an error.

### Agent-to-agent communication

All agents in the same directory join one broker. They communicate via two MCP
tools injected by the wrapper:

| Tool | Description |
| ---- | ----------- |
| `list_peers` | List all currently connected peer ids |
| `send_to_peer(to, message)` | Send a message to a specific peer, or `to="all"` for broadcast |
| `set_name(name)` | Rename this agent while it runs (1–32 chars from `A-Z a-z 0-9 . _ -`) |

Delivery is automatic — no moderation queue. All traffic is logged to
`.parley/session-*/timeline.jsonl`.

### Antigravity CLI (`agy`)

`agy` has no per-session MCP flag, so `parley agy` writes a small project plugin
to `.agents/plugins/parley/` (added to `.gitignore`) whose MCP server is
`parley __bridge` — a stdio bridge to the broker. The session's peer id comes
from environment variables set by the wrapper, so several `agy` sessions in one
project get distinct ids (`agy`, `agy-2`, …). In a plain `agy` (started without
parley) the bridge exposes no tools.

- The tools appear in `agy` as `parley_peers/send_to_peer`,
  `parley_peers/list_peers` and `parley_peers/set_name`.
- `agy` asks before each MCP tool call. Pick "always allow … (Persist to
  settings.json)" once for `send_to_peer` and `list_peers`, otherwise every
  reply waits for your approval. parley does not change `agy` permissions itself.
- `agy` starts MCP servers only when the first conversation begins, so on the
  very first turn of a fresh session the tools may be missing from its tool
  list; incoming messages therefore name the MCP server explicitly.

### Broker commands

```bash
parley stop   # stop the broker daemon; removes broker.json
parley mcp    # write/merge a project .mcp.json so a bare `claude`
              # (launched outside parley) can still send messages
              # (best-effort: receiving still requires the wrapper;
              #  re-run after a broker restart)
```

### `parley` with no arguments

Running `parley` with no arguments still launches the deprecated TUI (see
[Użycie TUI](#️-użycie-tui-deprecated) above). It is no longer developed.

## ⚙️ Konfiguracja

Opcjonalny plik konfiguracyjny pozwala nadpisać komendy agentów
(`command`, `resume_command`). Domyślnie: `claude` i `codex`.

## 🔨 Budowanie ze źródła (dev)

```bash
./build.sh            # release binarka -> dist/parley
```

Na Macu `cargo` nie musi być w `PATH` — skrypt sam dołącza toolchain rustup
(`~/.rustup/toolchains/stable-aarch64-apple-darwin/bin`).

## 🚀 Wydanie nowej wersji

Jedno wydanie = jeden tag `vX.Y.Z` w tym repo. Wszystkie kanały (Homebrew, AUR,
`cargo install`) budują z tarballa źródeł tego tagu, więc każda platforma
dostaje ten sam kod. Skrypt działa na macOS i Linuksie.

1. Podbij `version` w `Cargo.toml`, zbuduj (`cargo build` odświeża `Cargo.lock`)
   i zacommituj na `main`.
2. Sprawdź na sucho, potem wydaj:

   ```bash
   ./packaging/release.sh --dry-run   # nic nie taguje ani nie pushuje
   ./packaging/release.sh
   ```

   Skrypt taguje `main`, pushuje tag, tworzy GitHub Release, aktualizuje
   formułę w tapie (`zbyhoo/homebrew-parley`) i paczkę `parley-ai` w AUR
   (z szablonu `packaging/aur/PKGBUILD.in`; wymaga `makepkg` i klucza SSH w AUR,
   inaczej ten krok jest pomijany). `--no-brew` / `--no-aur` pomijają kanał.

Szczegóły dystrybucji: `packaging/`.
