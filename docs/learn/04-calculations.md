# 4. Calculate from current game values

[All documentation](../README.md#beginner-course)

| Previous | You are here | Next |
| --- | --- | --- |
| [3. Make features adjustable](03-settings.md) | Learn · 4. Calculate from current game values | [5. Finish the menu and own its assets](05-menu-and-assets.md) |

**Goal:** Stop hardcoding `20` or `30`. Read each tank's vanilla HP directly from WARNO and multiply it — so if Eugen buffs or nerfs the base tank later, your mod scales automatically.

## Step 1: Clear the fixed `health: 30` override

Open `MyFirstMod/YMB/.ymb/config.yaml` and delete `health: 30` (keep `enabled: true`):

```yaml
version: 3
mods:
  first_mod:
    patches:
      gameplay.health:
        enabled: true
```

No amount of clever math can win an argument against an explicit local `health: 30` override.

## Step 2: Read vanilla HP and multiply it

Replace `YMB/mods/first_mod/config/patch/gameplay/health/ymb.patch.yaml` with:

```yaml
version: 3
id: gameplay.health
name: M1A1 health multiplier
scope: prod
readValues:
  baseHealth:
    file: GameData/Generated/Gameplay/TacticalUnits.ndf
    path: Descriptor_Unit_M1A1_Abrams_US.ModulesDescriptors.[TBaseDamageModuleDescriptor].MaxPhysicalDamages
variables:
  healthMultiplier: 2
  health: ${round(baseHealth * healthMultiplier)}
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

Run `.\YMB.exe build --mod first_mod`.

| Piece | What it does |
| --- | --- |
| `readValues.baseHealth` | Reads vanilla `MaxPhysicalDamages` (`10`) before patching |
| `healthMultiplier` | Adjustable knob (`2` by default) |
| `round(baseHealth * healthMultiplier)` | Computes a clean whole number (`20`) |

> [!TIP]
> Re-running `build` or `sync` **never** keeps doubling yesterday's boosted tank (`10 → 20 → 40 → 80`) — YMB always reads from the saved vanilla original in `.ymb/state/`.

## Step 3: Tune the multiplier locally

Add `healthMultiplier: 1.5` in `MyFirstMod/YMB/.ymb/config.yaml`:

```yaml
version: 3
mods:
  first_mod:
    patches:
      gameplay.health:
        enabled: true
        variables:
          healthMultiplier: 1.5
```

Run `.\YMB.exe build --mod first_mod`. M1A1 preview health is now `15` (`10 × 1.5`), while the patch file's default stays `2`.

## Step 4: Scale two tanks from their own originals

Replace `patch/gameplay/health/ymb.patch.yaml` with this two-tank version so each tank reads its own base HP:

```yaml
version: 3
id: gameplay.health
name: Abrams health multiplier
scope: prod
readValues:
  m1a1BaseHealth:
    file: GameData/Generated/Gameplay/TacticalUnits.ndf
    path: Descriptor_Unit_M1A1_Abrams_US.ModulesDescriptors.[TBaseDamageModuleDescriptor].MaxPhysicalDamages
  m1ipBaseHealth:
    file: GameData/Generated/Gameplay/TacticalUnits.ndf
    path: Descriptor_Unit_M1IP_Abrams_US.ModulesDescriptors.[TBaseDamageModuleDescriptor].MaxPhysicalDamages
variables:
  healthMultiplier: 2
  units:
    - descriptor: Descriptor_Unit_M1A1_Abrams_US
      baseHealth: ${m1a1BaseHealth}
    - descriptor: Descriptor_Unit_M1IP_Abrams_US
      baseHealth: ${m1ipBaseHealth}
targets:
  - file: GameData/Generated/Gameplay/TacticalUnits.ndf
    operations:
      - forEach: ${units}
        as: unit
        do:
          - op: modify
            selector:
              kind: field
              by: path
              value: ${unit.descriptor}.ModulesDescriptors.[TBaseDamageModuleDescriptor].MaxPhysicalDamages
            value: ${round(unit.baseHealth * healthMultiplier)}
```

Build again: with your local `healthMultiplier: 1.5`, both `Descriptor_Unit_M1A1_Abrams_US` and `Descriptor_Unit_M1IP_Abrams_US` are now `15` HP! Keep this two-tank patch and `healthMultiplier: 1.5` for Lesson 5.

### Try it yourself

Change your local `healthMultiplier` to `1.2`, predict the preview value (`12`), build to verify, then put `1.5` back. Run `build` twice in a row to confirm it stays `15` instead of climbing to `23`. Want more helpers (`sum`, `pluck`, conditionals)? Check the [Expressions reference](../references/expressions.md).

| Previous | You are here | Next |
| --- | --- | --- |
| [3. Make features adjustable](03-settings.md) | Learn · 4. Calculate from current game values | [5. Finish the menu and own its assets](05-menu-and-assets.md) |
