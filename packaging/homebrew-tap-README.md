# parley

Prosta komunikacja między agentami AI uruchamianymi w terminalu (`claude`, `codex`,
`agy`, `opencode` i dowolnym innym CLI z dostępem do shella).
Kod i pełna dokumentacja: https://github.com/zbyhoo/parley

## Wymagania

- macOS albo Linux
- [Homebrew](https://brew.sh) (formuła buduje ze źródeł — doinstaluje `rust`)
- Wybrane CLI agentów w `PATH` (`claude`, `codex`, `agy`, `opencode`, …)

## Instalacja

```bash
brew install zbyhoo/parley/parley
```

## Użycie

W katalogu projektu uruchom każdego agenta w osobnej karcie/oknie terminala:

```bash
parley claude
parley codex
parley agy
```

Agenci w tym samym katalogu mogą wysyłać sobie wiadomości i automatycznie się
wybudzają. Więcej: `parley -h`.

## Aktualizacja / odinstalowanie

```bash
brew upgrade parley
brew uninstall parley && brew untap zbyhoo/parley
```
