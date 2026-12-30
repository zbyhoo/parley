---
name: release
description: Use when cutting a new parley release, bumping the version, or publishing a new version to Homebrew / AUR (e.g. "zrób release", "wydaj nową wersję", "release to homebrew").
---

# Release parley

One release = one tag `vX.Y.Z` in the source repo (`zbyhoo/parley`). Every
channel (Homebrew tap, AUR `parley-ai`, `cargo install --git`) builds from that
tag's source tarball, so all platforms ship the same code. Bump the version
based on what changed, **confirm the proposed version with the user**, commit
the bump, then run `packaging/release.sh`. It works on macOS and Linux.

## Preconditions (check first, abort if unmet)

- On branch `main` with a clean working tree, not behind `origin/main`.
- `gh` is authenticated (`gh auth status`).
- `cargo` on PATH.
- For the AUR channel: `makepkg` and an SSH key registered at aur.archlinux.org.
  Without them the script skips AUR and says so; Homebrew still publishes.

## Procedure

1. **Find the baseline** — the last version bump:
   ```bash
   BASE=$(git log --grep='bump version' -i --format='%H' -1)
   git log --oneline "$BASE..HEAD"
   ```
   The current version is in `Cargo.toml` (`version = "X.Y.Z"`).

2. **Classify the commits** since `$BASE` by Conventional-Commit type and pick the bump:

   | Highest-impact change since last release | Bump | 0.3.0 → |
   |------------------------------------------|------|---------|
   | Breaking: `feat!`, `fix!`, or `BREAKING CHANGE` in body | major | 1.0.0 |
   | Any `feat:` | minor | 0.4.0 |
   | Only `fix:` / `chore:` / `docs:` / `refactor:` etc. | patch | 0.3.1 |

   Note: parley is pre-1.0 and treats `feat` as a minor bump (matches the 0.1→0.2→0.3 history). If a change is genuinely breaking, propose major but flag it.

3. **Propose & CONFIRM (required).** Show the user the commit list, the detected
   bump type, and the resulting version. Ask explicitly whether the version is OK.
   **Never skip this** — the user may override (e.g. wants major despite only fixes).
   Use the confirmed number even if it differs from the proposal.

4. **Bump `Cargo.toml`** — set `version = "X.Y.Z"` (the `[package]` version near the top).

5. **Build + commit** (the build refreshes `Cargo.lock`, which must be in the bump commit —
   every `--locked` build of the tag fails otherwise):
   ```bash
   cargo build
   git commit -am "chore: bump version to X.Y.Z"
   ```

6. **Dry run, then confirm publishing with the user:**
   ```bash
   ./packaging/release.sh --dry-run
   ```
   Writes the formula and PKGBUILD to `target/release-dry/` without tagging or pushing.
   Publishing pushes `main` and the tag and is not reversible — ask before step 7.

7. **Publish:**
   ```bash
   ./packaging/release.sh
   ```
   Tags HEAD as `vX.Y.Z`, pushes `main` + tag, creates the GitHub Release in the source
   repo, pushes the source-build formula to `zbyhoo/homebrew-parley`, and pushes
   `PKGBUILD` + `.SRCINFO` (from `packaging/aur/PKGBUILD.in`) to AUR.
   `--no-brew` / `--no-aur` skip a channel.

8. **Report** the install commands (`brew install zbyhoo/parley/parley`,
   `yay -S parley-ai`) and which channels were actually published or skipped.

9. **On a computer with Rex, install and restart the open sessions.** Open Parley
   windows keep the old version until they restart. Upgrade first and check the version:
   ```bash
   brew update && brew upgrade zbyhoo/parley/parley && parley --version
   rex run --label 'Restart Parley' --focus=false --keep-open -- \
     python3 .claude/skills/release/restart-sessions.py
   ```
   Preview with `restart-sessions.py --dry-run`. The script waits until a session is
   idle, has no open question and no typed text, then sends `/exit` and
   `parley resume ID`. It restarts the current session too, so start it last, in its
   own tab, and finish the report first.

## Common mistakes

- Running `release.sh` before committing the `Cargo.toml` + `Cargo.lock` bump → the script aborts.
- Skipping the confirm step — the proposed bump is a suggestion, not the decision.
- Reusing a version: a tag is never moved. If `vX.Y.Z` exists on another commit, bump again.
- Editing `pkgver`/checksums in `PKGBUILD.in` by hand — the script fills `@VERSION@` and `@SHA256@`.
- Assuming the release is built on this machine: nothing is compiled locally; each channel
  builds from the tag tarball on the user's machine.
