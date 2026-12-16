# 7. Rebuild, restore, and share your mod

← [6. Add an optional training project](06-combine-projects.md) · [Course index](../README.md#beginner-course) · Next: [All documentation](../README.md) →

**Goal:** Verify your stacked mod end-to-end, prove you can undo everything cleanly back to vanilla without losing a line of your project, and learn how to package and share your work.

## Step 1: Verify the full stack

From `MyFirstMod/YMB/`:

```powershell
.\YMB.exe list --mod tank_training
.\YMB.exe explain --mod tank_training
.\YMB.exe build --mod tank_training --require-all
```

*(`--require-all` fails if any optional patch would be skipped. Use it before every release.)*

Check the preview: sleek `40`-size title + hover tooltip, `18` HP M1A1, `15` HP M1IP, every other unit vanilla. Sync with `.\YMB.exe sync --mod tank_training --yes` and run `GenerateMod.bat` to test in WARNO.

## Step 2: Undo cleanly and rebuild

Always preview restore first with `-n` / `--dry-run` (or toggle **`[4] dry-run`** in `YMB.exe`):

```powershell
.\YMB.exe restore --mod first_mod --mod tank_training --dry-run
```

Everything look right? Restore the vanilla originals:

```powershell
.\YMB.exe restore --mod first_mod --mod tank_training --yes
```

Restoring puts back files that existed before sync and removes the copies YMB added. Your projects under `YMB/mods/` stay intact.

> [!NOTE]
> `clean` clears disposable caches and previews; it is **not** an undo command. Caches rebuild themselves — keep `.ymb/backups/` intact while any synced files are tracked.

## Step 3: Survive the next WARNO patch

When Eugen updates WARNO, follow [After a WARNO update](../guide.md#after-a-warno-update):
1. Back up `YMB/mods/`, `.ymb/config.yaml`, and `.ymb/backups/`.
2. Run `.\YMB.exe restore --yes` *before* refreshing WARNO data.
3. Run `UpdateMod.bat` in `MyFirstMod/`.
4. Run `.\YMB.exe build --mod tank_training` — fix any renamed target with `find`, then `sync` and `GenerateMod.bat`.

## Step 4: Share your mod

- **Steam Workshop:** Compile with `GenerateMod.bat`, then upload with WARNO's `UploadMod.bat` (see WARNO's `modding_manual.pdf`).
- **Editable YMB project and one-click `Deploy-<Mod>.exe` installer:**
  1. Set `version`, `repository`, and `release.url` (for example `"${mod.repository}/releases/download/${majorMinor(mod.version)}/first_mod-config.zip"`) in `config/mod.yaml`.
  2. Package locally with `.\YMB.exe release --mod first_mod`. This creates `config/dist/first_mod-config.zip` and `Deploy-first_mod.exe`.
  3. Or push to `master` (stable), `dev` (preview), or a version branch (`x.x` / `x.x.x`) and let the `.github/workflows/release.yml` workflow that `init` created publish the `x.x` release for you. A YAML-only project needs no Rust to build or tweak.
- **README essentials:** What changes, which project ID to select (`first_mod` vs `tank_training`), which variables players can tweak (`healthMultiplier`, `trainingMultiplier`), how to apply and undo, and a working credit link to [YMB](https://github.com/Yokaiste/YMB).

## Graduation challenge

Pick a third real unit with `.\YMB.exe find --file GameData/Generated/Gameplay/TacticalUnits.ndf --name ...`, add it to `readValues` and `variables.units` in `first_mod`, predict its `1.5×` HP, and verify the preview.

Congrats — you went from zero to a clean, maintainable, multi-project WARNO mod! Where to next?
- Keep building with YAML using [Configuration](../configuration.md) and [NDF & Expressions](../ndf-and-expressions.md)
- Level up to native Rust generators in the [Hands-on Rust Health Generator Walkthrough](../generators.md#hands-on-lesson-write-and-test-a-health-generator)
- Show off your mod or ask questions in the [YSM Community Discord](https://discord.gg/33Sqn6dTjf)

← [6. Add an optional training project](06-combine-projects.md) · [Course index](../README.md#beginner-course) · Next: [All documentation](../README.md) →
