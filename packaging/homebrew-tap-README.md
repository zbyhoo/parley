# parley

Parley pozwala zarządzać zespołem agentów z jednej rozmowy w terminalu.
Kod i pełna dokumentacja: https://github.com/zbyhoo/parley

## Wymagania

- macOS albo Linux
- [Homebrew](https://brew.sh) (formuła buduje ze źródeł — doinstaluje `rust`)
- Wybrane CLI agentów w `PATH` (`claude`, `codex`, `pi`, `agy`)

## Instalacja

```bash
brew install zbyhoo/parley/parley
```

## Użycie

W katalogu projektu uruchom `parley`, aby wybrać koordynatora. Możesz też
od razu wybrać `parley codex`, `parley claude` lub `parley pi`. Rex i Herdr otworzą
monitor automatycznie, chyba że podasz `--no-monitor`. W innych terminalach
uruchom `parley monitor` w drugim panelu. Listę wykrytych modeli pokaże `parley models`.

## Aktualizacja / odinstalowanie

Przed aktualizacją z 1.x wyłącz autostart usługi i zatrzymaj harmonogramy.
Kroki opisuje [przejście z 1.x](https://github.com/zbyhoo/parley/blob/main/docs/compatibility.md).

```bash
brew upgrade parley
brew uninstall parley && brew untap zbyhoo/parley
```
