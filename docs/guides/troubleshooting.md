# Find and fix a failed change

[All documentation](../README.md#everyday-guides)

| Previous | You are here | Next |
| --- | --- | --- |
| [Update, undo, and clean up](update-and-recover.md) | Guides · 3/3 · Find and fix a failed change | [Documentation](../README.md) |

[Changed files since sync](#changed-files-since-sync) · [NDF syntax errors](#ndf-syntax-errors) · [Interrupted operations](#interrupted-operations) · [Report a YMB bug](#report-a-ymb-bug)

Start by spotting *which* stage failed. A spotless preview can't fix a `GenerateMod.bat` you forgot to run.

| Symptom | Check first |
| --- | --- |
| `YMB.exe` won't run or says no WARNO mod found | Folder layout (`YMB/` sits beside `GameData/` & `CommonData/`) or `paths.gameRoot` |
| `build` fails | The inline code snippet + `^` caret, file path, and **Fix** line YMB printed |
| `sync` refuses to overwrite a file | External manual edits or backup status (`doctor`) |
| `GenerateMod.bat` fails | WARNO's own type, asset, or reference error |
| Nothing changed in WARNO | Did `sync` run? Did `GenerateMod.bat` succeed? Is the mod enabled? Right unit variant? |

## Quick fix lookup

| Problem | Next step |
| --- | --- |
| Mod doesn't show up | Check `mods/<id>/config/ymb.mod.yaml` exists and run `doctor` |
| Patch didn't run | Run `explain` with the exact same filters |
| YAML syntax error | Check spaces vs tabs, missing quotes around `: `, and the `^` caret line |
| Selector matched nothing (`E16`) | Run `find --file <target> --name <part>` and update the selector |
| Selector matched multiple items (`E17`) | Narrow by exact name, `#0`/`#1` index, or a field predicate |
| Two mods conflict (`E21`) | Check the saved conflict files under `.ymb/build/conflicts/` and see [Layering](../learn/06-combine-projects.md) |
| Optional feature silently skipped (`W2`) | Run `build --require-all` to see the underlying mismatch |
| Backup missing or damaged (`E11`) | Don't delete `.ymb/state/` — restore the missing backup from a clean copy |

## Changed files since sync

If you (or a WARNO patch) edited a synced file directly in `GameData/` or `CommonData/`, `sync` and `recover` pause instead of blindly clobbering your work (`E12`).

1. Copy any manual edits you care about into your YMB project (or a safe backup folder).
2. Explicitly authorize resetting those tracked files:

```powershell
.\YMB.exe sync --mod first_mod --yes --reset-changed
```

*(Or `recover --yes --reset-changed` to restore vanilla without re-applying.)* `--reset-changed` is a deliberate discard flag — it cannot be paired with `--dry-run`.

## NDF syntax errors

YMB parses every touched NDF file before saving and shows the exact broken line with a `^` pointer. Classic culprit — missing commas inside NDF lists:

```ndf
// Broken:
MagnifiableWidthHeight = [1500.0 90.0]

// Fixed:
MagnifiableWidthHeight = [1500.0, 90.0]
```

Other usual suspects: unclosed quotes, unclosed `/* ... */` comments, or missing `=`. A failed syntax check never touches live game files or persistent identities.

## Interrupted operations

If power drops or you kill YMB mid-write, YMB's transaction journal records every change so the next `build` or `sync` rolls it back safely before starting fresh. Never delete `.ymb/state/`, `.ymb/lock/`, or `.ymb/transaction/` while a YMB command is running. For deeper rollback rules, see [Recovery records and interrupted writes](../advanced/recovery.md).

## Report a YMB bug

Post in the troubleshooting forum on [YSM Community Discord](https://discord.gg/33Sqn6dTjf) with:
- Your YMB version (`.\YMB.exe --version`), exact command, and full error output (`--verbose`)
- What you expected vs what happened, plus the smallest repro
- Strip any personal Windows folder names before pasting

| Previous | You are here | Next |
| --- | --- | --- |
| [Update, undo, and clean up](update-and-recover.md) | Guides · 3/3 · Find and fix a failed change | [Documentation](../README.md) |
