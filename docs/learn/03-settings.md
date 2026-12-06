# 3. Make features adjustable

[All documentation](../README.md#beginner-course)

| Previous | You are here | Next |
| --- | --- | --- |
| [2. Change unit health](02-unit-health.md) | Learn · 3. Make features adjustable | [4. Calculate from current game values](04-calculations.md) |

**Goal:** Override M1A1 health to `30` without touching your mod files, toggle a patch on/off cleanly, and test `dev` scope for work-in-progress features.

## Starting point

Make sure `YMB/mods/first_mod/config/patch/gameplay/health/ymb.patch.yaml` holds the single-tank patch from Lesson 2:

```yaml
version: 3
id: gameplay.health
name: M1A1 health
scope: prod
variables:
  health: 20
targets:
  - file: GameData/Generated/Gameplay/TacticalUnits.ndf
    operations:
      - op: modify
        selector:
          kind: field
          by: path
          value: Descriptor_Unit_M1A1_Abrams_US.ModulesDescriptors.[TBaseDamageModuleDescriptor].MaxPhysicalDamages
        value: ${health}
```

## Step 1: Override settings locally in `.ymb/config.yaml`

Hardcoding tweaks inside a mod's files means losing them on the next mod update. Instead, personal tweaks live in `YMB/.ymb/config.yaml` (which layers on top of the root `ymb.config.yaml` defaults).

Create `MyFirstMod/YMB/.ymb/config.yaml` (or add `mods:` to it if it already exists):

```yaml
version: 3
mods:
  first_mod:
    patches:
      gameplay.health:
        variables:
          health: 30
```

Build again:

```powershell
.\YMB.exe build --mod first_mod
```

Check `Descriptor_Unit_M1A1_Abrams_US` in the preview — `MaxPhysicalDamages` is now `30`, even though `ymb.patch.yaml` still says `20`. Your local override wins cleanly.

## Step 2: Turn a feature off (and watch YMB clean up)

Add `enabled: false` to your local override:

```yaml
version: 3
mods:
  first_mod:
    patches:
      gameplay.health:
        enabled: false
        variables:
          health: 30
```

Run `.\YMB.exe build --mod first_mod`. Notice two things:
1. `gameplay.health` disappears from the build.
2. `TacticalUnits.ndf` disappears from `.ymb/build/output/` because nothing left edits it (your welcome title is still there).

If you run `sync --mod first_mod --yes` while a feature is disabled, YMB automatically restores `TacticalUnits.ndf` back to its saved vanilla original. No leftover zombie edits!

Switch `enabled:` back to `true` and rebuild — `30` HP is right back.

## Step 3: Hide experiments in `scope: dev`

Working on an experimental tweak you don't want in everyday builds? Change `scope: prod` to `scope: dev` inside `patch/gameplay/health/ymb.patch.yaml`, then compare:

```powershell
.\YMB.exe build --mod first_mod
.\YMB.exe build --mod first_mod --scope dev
```

*(In the interactive `YMB.exe` menu, press **`C`** to toggle `scope` between `normal` and `dev + normal`!)*

The normal build skips `gameplay.health`; `--scope dev` includes both `prod` and `dev` patches.

Put `scope: prod` back before moving to Lesson 4.

## Checkpoint

| Setting | Leave at |
| --- | --- |
| `patch/gameplay/health/ymb.patch.yaml` → `scope` | `prod` |
| `patch/gameplay/health/ymb.patch.yaml` → `health` | `20` |
| `.ymb/config.yaml` → `enabled` | `true` |
| `.ymb/config.yaml` → `health` | `30` |

### Try it yourself

Delete *only* the `health: 30` line from `.ymb/config.yaml`, predict the preview value (`20` — the patch default!), and build to verify. Put `health: 30` back, then head to [Lesson 4](04-calculations.md) to replace fixed numbers with live game-value math.

| Previous | You are here | Next |
| --- | --- | --- |
| [2. Change unit health](02-unit-health.md) | Learn · 3. Make features adjustable | [4. Calculate from current game values](04-calculations.md) |
