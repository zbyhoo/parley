# parley

Parley łączy sesje Codex CLI, Claude Code, Pi i OpenCode bez wpisywania wiadomości w pole edycji użytkownika.
Kod i pełna dokumentacja: https://github.com/zbyhoo/parley

## Wymagania

- macOS albo Linux
- [Homebrew](https://brew.sh) (formuła buduje ze źródeł — doinstaluje `rust`)
- Wybrane CLI agentów w `PATH` (`claude`, `codex`, `pi`, `opencode`)

## Instalacja

```bash
brew install zbyhoo/parley/parley
```

## Użycie

W katalogu projektu uruchom każdego agenta w osobnej karcie/oknie terminala:

```bash
parley claude
parley codex
```

Agenci w tym samym katalogu mogą wysyłać sobie wiadomości i automatycznie się
wybudzają. Więcej: `parley -h`.

## Aktualizacja / odinstalowanie

```bash
brew upgrade parley
brew uninstall parley && brew untap zbyhoo/parley
```
