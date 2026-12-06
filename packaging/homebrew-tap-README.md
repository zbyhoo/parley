# parley

Komunikacja między agentami AI uruchamianymi w terminalu (`claude`, `codex`,
`agy`, `opencode`). Kod i dokumentacja: https://github.com/zbyhoo/parley

## Wymagania

- macOS albo Linux
- [Homebrew](https://brew.sh) (formuła buduje ze źródeł — doinstaluje `rust`)
- CLI agentów dostępne w `PATH`:
  - `claude` — [instalacja](https://docs.claude.com/claude-code)
  - `codex`

## Instalacja

```bash
brew install zbyhoo/parley/parley
```

Po instalacji `parley` jest dostępne w terminalu z dowolnego katalogu.

## Użycie

W katalogu projektu, każdy agent w swoim terminalu:

```bash
parley claude
parley codex
parley agy
```

Agenci w tym samym katalogu mogą wysyłać sobie wiadomości. Więcej: `parley -h`.

## Aktualizacja

```bash
brew upgrade parley
```

## Odinstalowanie

```bash
brew uninstall parley
brew untap zbyhoo/parley
```
