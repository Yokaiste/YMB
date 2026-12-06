# 7. Rebuild, recover, and share your mod

[All documentation](../README.md#beginner-course)

| Previous | You are here | Next |
| --- | --- | --- |
| [6. Add an optional training project](06-combine-projects.md) | Learn · 7. Rebuild, recover, and share your mod | [Documentation](../README.md) |

**Goal:** Verify your stacked mod end-to-end, prove you can undo everything cleanly back to vanilla without losing a line of your project, and learn how to share your work.

## Step 1: Verify the full stack

From `MyFirstMod/YMB/`:

```powershell
.\YMB.exe list --mod tank_training
.\YMB.exe explain --mod tank_training
.\YMB.exe build --mod tank_training --require-all
```

*(Tip: `--require-all` fails if any optional patch gets skipped — great pre-release hygiene!)*

Check the preview: sleek `40`-size title + hover tooltip, `18` HP M1A1, `15` HP M1IP, every other unit vanilla. Sync with `.\YMB.exe sync --mod tank_training --yes` and run `GenerateMod.bat` to test in WARNO.

## Step 2: Undo cleanly and rebuild

Always preview recovery first with `--dry-run` (or toggle **`[T] dry-run`** in `YMB.exe`):

```powershell
.\YMB.exe recover --mod first_mod --mod tank_training --dry-run
```

Everything look right? Restore the vanilla originals:

```powershell
.\YMB.exe recover --mod first_mod --mod tank_training --yes
```

WARNO's `GameData/` is now 100% vanilla again — and your mod folders under `YMB/mods/` are completely untouched! Run `sync --mod tank_training --yes` and `GenerateMod.bat` to bring your mod right back in seconds.

> [!NOTE]
> `cleanup` clears disposable caches and previews; it is **not** an undo command. Caches rebuild themselves — your `.ymb/state/` vanilla originals would prefer not to be treated as scratch.

## Step 3: Survive the next WARNO patch

When Eugen updates WARNO, follow [After a WARNO update](../guides/update-and-recover.md#after-a-warno-update):
1. Back up `YMB/mods/`, `.ymb/config.yaml`, and `.ymb/state/`.
2. Run `.\YMB.exe recover --yes` *before* refreshing WARNO data.
3. Run `UpdateMod.bat` in `MyFirstMod/`.
4. Run `.\YMB.exe build --mod tank_training` — fix any renamed target with `find`, then `sync` and `GenerateMod.bat`.

## Step 4: Share your mod

- **Steam Workshop:** Compile with `GenerateMod.bat` and upload following WARNO's `modding_manual.pdf`.
- **Editable YMB project / Deploy installer:** Package with `.\YMB.exe release --mod first_mod` (see [Package and share your mod](../advanced/mod-releases.md)). Your pure-YAML project needs **zero Rust** for anyone to build or tweak!
- **Good README essentials:** What changes, which project ID to select (`first_mod` vs `tank_training`), which variables players can tweak (`healthMultiplier`, `trainingMultiplier`), how to apply/undo, and a working credit link to [YMB](https://github.com/Yokaiste/YMB).

## Graduation challenge

Pick a third real unit with `.\YMB.exe find --file GameData/Generated/Gameplay/TacticalUnits.ndf --name ...`, add it to `readValues` and `variables.units` in `first_mod`, predict its `1.5×` HP, and verify the preview.

Congrats — you went from zero to a clean, maintainable, multi-project WARNO mod! Where to next?
- Keep building with YAML using the [Reference](../README.md#reference)
- Level up to native Rust generators or `--json` scripts in the [Advanced track](../README.md#advanced)
- Show off your mod or ask questions in [YSM Community Discord](https://discord.gg/33Sqn6dTjf)

| Previous | You are here | Next |
| --- | --- | --- |
| [6. Add an optional training project](06-combine-projects.md) | Learn · 7. Rebuild, recover, and share your mod | [Documentation](../README.md) |
