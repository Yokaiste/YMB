# User Guide & Troubleshooting

[All documentation](README.md)

## Interactive menu

Double-click `YMB.exe` (or run `.\YMB.exe` with no arguments in a terminal) to open the menu.

- The **status card** at the top shows your WARNO mod folder, the current selection, and the recommended next step. Its border turns amber when dry-run is on or an interrupted operation needs attention, and red when a config file has errors.
- Move with the arrow keys (or `h` `j` `k` `l`) and press **Enter**, or press a shortcut key:

| Key | Command | What it does |
| --- | --- | --- |
| `1` | `build` | Save a preview in `.ymb/build/output/` without touching WARNO |
| `2` | `sync` | Back up the originals and apply your mods to the WARNO mod folder |
| `3` | `validate` | Check configs, selectors, and NDF syntax without writing files |
| `4` | `recover` | Restore the saved originals and remove files YMB created |
| `5` / `6` | `list` / `explain` | Show projects and patches, and why each patch runs or is skipped |
| `7` | `find` | Search WARNO NDF files by name, type, or field |
| `8` | `doctor` | Check paths, backups, and tracked files |
| `9` | `init` | Create a starter mod project |
| `A` | `cleanup` | Delete previews, caches, and temporary folders |
| `B` | `projects` | Choose active projects (`Space` toggles, `A` selects all or none, `Enter` saves) |
| `C` | `scope` | Switch between `prod` and `dev + prod` patches |
| `D` | `details` | Show full reports (same as `--verbose`) |
| `T` | `dry-run` | Preview commands without writing files |
| `E` / `H` | `settings` / `help` | Show storage paths, or the workflow and shortcut guide |
| `P` / `G` | `release` / `generators` | Package a mod release, or sync Rust generator manifests |
| `R` | `install-rust` | Install portable Rust under `.ymb/engine/` (only needed for Rust generators) |
| `:` / `/` / `Tab` | Command line | Type any CLI command with flags, such as `build --mod ysm --verbose` |
| `0` / `Esc` | `exit` | Close YMB |

## Everyday build & play cycle

```powershell
.\YMB.exe build                      # 1. Preview changes in .ymb/build/output/
.\YMB.exe sync --yes                 # 2. Back up originals and apply to WARNO
Push-Location ..
.\GenerateMod.bat                    # 3. Compile, then enable the mod in Mod Center
Pop-Location
```

Edit `YMB/.ymb/config.yaml` to change variables or disable patches. Run `.\YMB.exe cleanup --yes` to free disk space.

If your WARNO mod folder contains only some game files, put the remaining originals in `base/` or `base.zip` beside `GenerateMod.bat`. See [game file lookup](configuration.md#game-file-lookup).

## Recovery and missing backups

Run `.\YMB.exe recover --dry-run` to preview the undo, then `.\YMB.exe recover --yes` to apply it. YMB restores every tracked file that existed before sync and removes every file it created. Base folders and ZIPs are never changed.

Keep `YMB/.ymb/state/` until recovery finishes. If a saved original is missing, YMB looks for an identical copy in your configured bases. If none matches, recovery stops: restore the backup, or point [`baseRoots`](configuration.md#game-file-lookup) at the game version you synced with, then try again.

## After a WARNO update

1. Back up `YMB/mods/`, `YMB/.ymb/config.yaml`, and `YMB/.ymb/state/`.
2. Inside `YMB/`, undo your last sync **before** updating the game data:
   ```powershell
   .\YMB.exe recover --yes
   ```
3. Run `UpdateMod.bat` in your WARNO mod folder. Update any base folders or archives you keep, too (by default, `base/` is searched before `base.zip`).
4. Rebuild and check for renamed descriptors:
   ```powershell
   .\YMB.exe build --verbose
   ```
5. Fix renamed descriptors with `.\YMB.exe find`, then run `sync --yes` and `GenerateMod.bat`.

## Updating installed mods with `Deploy-<Mod>.exe`

Put the new `Deploy-<Mod>.exe` in your WARNO mod folder (beside `GameData/` and `GenerateMod.bat`) and run:

```powershell
.\Deploy-<Mod>.exe --preserve-user-data
```

`--preserve-user-data` keeps `YMB/.ymb/config.yaml` and each mod's saved data (such as YSM's saved-deck IDs). The portable Rust toolchain is always kept.

## Troubleshooting

| Symptom / code | Cause | Fix |
| --- | --- | --- |
| Changes don't show in WARNO | Only a preview was built, or `GenerateMod.bat` was skipped | Run `YMB.exe sync --yes`, then `GenerateMod.bat`, and enable the mod in Mod Center. |
| `E12` (file changed outside YMB) | A tracked file in `GameData/` was edited by hand | Back up your edit, then re-run `sync` or `recover` with `--reset-changed`. |
| `E14` / `E15` (NDF syntax or selector error) | A typo, or Eugen renamed a descriptor | Read the source excerpt under the `^` marker, or run `YMB.exe find --file ... --name ...`. |
| `E21` (`ConflictError`) | Two mods edit the same lines without explicit layering | Compare the `Current` and `Incoming` contributors and the files in `.ymb/build/conflicts/`, or set `priority` and `allowWriteToModifiedFiles: true` on the later mod. |
| Interrupted operation (`doctor`) | A previous `sync` or `recover` stopped mid-write | Run `YMB.exe recover --yes` (or `build`). YMB rolls the operation back first. |
| `E38` (`RustRequired`) | A mod must compile a Rust generator from source | Run `YMB.exe install-rust`, or add `--install-rust` to your command. |
| `CreateNewMod.bat` / `GenerateMod.bat` fails | Python 3 is missing, or Windows opens the Microsoft Store instead | Install Python 3 from python.org (tick "Add python.exe to PATH") and turn off the `python.exe`/`python3.exe` App execution aliases in Windows Settings. |

Need more help? Open an issue or ask in the [**YSM Community Discord**](https://discord.gg/33Sqn6dTjf) and include your `YMB.exe doctor` output.
