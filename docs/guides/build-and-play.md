# Build, apply, and play

[All documentation](../README.md#everyday-guides)

| Previous | You are here | Next |
| --- | --- | --- |
| [Everyday guides](../README.md#everyday-guides) | Guides · 1/3 · Build, apply, and play | [Update, undo, and clean up](update-and-recover.md) |

[Interactive menu](#interactive-menu) · [Command cheat sheet](#command-cheat-sheet) · [Preview before applying](#preview-before-applying) · [Selecting projects and patches](#selecting-projects-and-patches)

The golden loop: **edit → build → inspect preview → sync → `GenerateMod.bat` → play**. Need a project first? Start at [Lesson 1](../learn/01-first-build.md).

```mermaid
flowchart LR
    A["Edit project"] --> B["build"]
    B --> C["Inspect preview"]
    C --> D["sync"]
    D --> E["GenerateMod.bat"]
    E --> F["Play WARNO"]
    F --> A
```

## Interactive menu

Double-click `YMB.exe` (or run `.\YMB.exe` with no arguments):
- Move with **↑ / ↓** and press **Enter**, or press any **shortcut key** (`1` build, `2` sync, `3` validate, `4` recover, `7` find, `8` doctor).
- Press **`B`** to toggle projects with interactive **Space checkboxes**.
- Press **`C`** (`scope`), **`D`** (`details`), or **`T`** (`dry-run`) to flip preferences instantly.
- Press **`:`** (or **`/`**) anytime to type a full CLI command with flags, like `build --mod wto --dry-run`.

## Command cheat sheet

Run from PowerShell inside `YMB/`:

| Command | What it does |
| --- | --- |
| `doctor` | Checks paths, tracked files, backups, locks, and rollback state |
| `list` | Shows discovered mods and patches (`--verbose` adds generators) |
| `explain` | Shows why every patch ran or got skipped |
| `find` | Searches vanilla NDF objects by `--name`, `--type`, or `--field` |
| `validate` | Checks everything without touching the existing preview |
| `build` | Saves a fresh preview in `.ymb/build/output/` (never touches WARNO) |
| `sync --yes` | Rebuilds, saves vanilla originals, and applies to `GameData/` & `CommonData/` |
| `recover --yes` | Restores tracked files from saved originals and removes added files |
| `cleanup` | Clears disposable caches and build scratch |
| `init` | Creates a starter mod project |
| `release` | Packages mod ZIPs and standalone `Deploy-<Mod>.exe` installers |

Run `.\YMB.exe <command> --help` for full flags.

## Preview before applying

```powershell
.\YMB.exe build --mod first_mod
```

Check `.ymb/build/output/` (and `deletions.json` if any files are removed). Happy with the preview? Sync the exact same selection and compile:

```powershell
.\YMB.exe sync --mod first_mod --yes
cd ..
.\GenerateMod.bat
```

Then enable the mod inside WARNO. YMB never runs `GenerateMod.bat` automatically — that's WARNO's own compiler.

## Selecting projects and patches

```powershell
.\YMB.exe build --mod first_mod
.\YMB.exe build --mod first_mod --patch gameplay.health
.\YMB.exe build --mod first_mod --scope dev
```

- Filters match IDs or display names (case-insensitive) and can be repeated.
- Required dependencies pull in automatically; unknown filters fail immediately with fuzzy `"Did you mean ...?"` hints.
- To permanently disable a feature, set `enabled: false` in `.ymb/config.yaml` and sync the whole project. Sync refuses partial subsets that would accidentally wipe another mod's edits on a shared file — recover shared files first if you want to swap mod combinations.

> [!TIP]
> Even when a command succeeds, check the **Findings** summary (e.g. `W8`/`W9` no-op warnings or skipped optional patches). Toggle **`[D]`** or pass `--verbose` for full targets and metrics, or `--no-cache` to bypass cached results.

Hit a snag? Jump to [Troubleshooting](troubleshooting.md). Need to roll back? See [Update, undo, and clean up](update-and-recover.md).

| Previous | You are here | Next |
| --- | --- | --- |
| [Everyday guides](../README.md#everyday-guides) | Guides · 1/3 · Build, apply, and play | [Update, undo, and clean up](update-and-recover.md) |
