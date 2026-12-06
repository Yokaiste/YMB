# Update, undo, and clean up

[All documentation](../README.md#everyday-guides)

| Previous | You are here | Next |
| --- | --- | --- |
| [Build, apply, and play](build-and-play.md) | Guides · 2/3 · Update, undo, and clean up | [Find and fix a failed change](troubleshooting.md) |

[Undo a sync](#undo-a-sync) · [Free disk space](#free-disk-space) · [After a WARNO update](#after-a-warno-update) · [Update YMB or a mod](#update-ymb-or-a-mod)

Not sure what state your folder is in? Run `.\YMB.exe doctor` first.

## Undo a sync

Preview what will be restored, then apply:

```powershell
.\YMB.exe recover --dry-run
.\YMB.exe recover --yes
```

Recovery puts back the exact vanilla bytes saved before your first `sync` and deletes any new files YMB added. Re-run `GenerateMod.bat` afterward so WARNO sees the restored files.

Narrow to specific mods if needed (`.\YMB.exe recover --mod first_mod --dry-run`), and run `doctor --verbose` to see which mods touched each file.

> [!WARNING]
> Recovery works on **whole files**. If two mods edited the same file, recovering one restores the whole file back to vanilla. Re-sync the mod you want to keep afterward. Always keep `.ymb/state/` intact while files are synced.

## Free disk space

Preview first with `.\YMB.exe cleanup --dry-run`:

| Command | Clears | Protects |
| --- | --- | --- |
| `cleanup` | Previews, result caches, selected mods' session caches/scratch, declared `tempPaths` | Compiler cache, `.ymb/state/` originals, mod `config/.ymb/`, `unsafeToRemove` paths |
| `cleanup --all` | Everything above + selected mods' compiler work + empty recovery records | Active tracked originals, personal files in recovery, mod persistent data |
| `Dev.bat clean` *(source repo only)* | Builder `target/`, `dist/`, previews, caches, mod sessions | Saved originals, settings, mod persistent data |

> [!WARNING]
> Deleting the entire `YMB/.ymb/` folder by hand wipes your local overrides (`.ymb/config.yaml`) **and** saved originals (`.ymb/state/`), without restoring synced WARNO files. Always run `recover --yes` first!

## After a WARNO update

1. Back up `YMB/mods/`, `.ymb/config.yaml`, and `.ymb/state/`.
2. Run `.\YMB.exe recover --yes` **before** updating WARNO mod data.
3. Run `UpdateMod.bat` in your WARNO mod folder.
4. Back in `YMB/`, run `.\YMB.exe doctor` and `.\YMB.exe build` with your usual selection.
5. Fix any renamed targets YMB reports (use `find`), review the preview, run `sync --yes`, and run `GenerateMod.bat`.

*(Already ran `UpdateMod.bat` before recovering? Read [Changed files since sync](troubleshooting.md#changed-files-since-sync) before touching `recover` so you don't overwrite fresh game files with old backups.)*

Use `build --require-all` after updates so skipped optional patches don't slip by unnoticed.

## Update YMB or a mod

Keep shared defaults in root `ymb.config.yaml` and personal tweaks in `.ymb/config.yaml`.

| Update path | What gets replaced | Tip |
| --- | --- | --- |
| **Portable YMB ZIP** | `YMB.exe`, `sdk/`, `docs/`, root `ymb.config.yaml` (keeps `mods/`, `.ymb/config.yaml`, `.ymb/state/`) | Back up any edits you made to root `ymb.config.yaml` |
| **`Deploy-<Mod>.exe` installer** | Checks new mods first, restores tracked files, replaces `YMB/`, and syncs | Pass `--preserve-user-data` to carry over compatible settings and selected mods' `config/.ymb/` identities |
| **Manual mod update** | Files inside `YMB/mods/<mod>/` | Preserve persistent identity files in `config/.ymb/` so existing decks/saves keep working |

Run `GenerateMod.bat` after any update — updated files sitting in `YMB/` won't sneak themselves into WARNO.

| Previous | You are here | Next |
| --- | --- | --- |
| [Build, apply, and play](build-and-play.md) | Guides · 2/3 · Update, undo, and clean up | [Find and fix a failed change](troubleshooting.md) |
