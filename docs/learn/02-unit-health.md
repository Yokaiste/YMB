# 2. Change unit health

← [1. Put your title in WARNO](01-first-build.md) · [Course index](../README.md#beginner-course) · Next: [3. Make features adjustable](03-settings.md) →

**Goal:** Give the regular US M1A1 Abrams `20` HP (up from vanilla `10`), then scale up to two tanks with `forEach` and an entire roster experiment with `bulk`. Keep `first_mod` and your welcome title intact.

## Step 1: Find the exact unit name with `find`

Never guess WARNO descriptor names. From `MyFirstMod/YMB/`, ask YMB to look it up for you (or press **`7`** in the `YMB.exe` menu):

```powershell
.\YMB.exe find --file GameData/Generated/Gameplay/TacticalUnits.ndf --name M1A1_Abrams_US
```

*(You can also filter by `--type TEntityDescriptor`, a direct top-level field like `--field ClassNameForDebug="'Unit_M1A1_Abrams_US'"`, or run a quick search like `.\YMB.exe find M1A1_Abrams`!)*

You'll see the exact descriptor name `Descriptor_Unit_M1A1_Abrams_US` (plus command/variant cousins with suffixes like `_CMD_US`). If you peek at that block inside `MyFirstMod/GameData/Generated/Gameplay/TacticalUnits.ndf` (read-only!), you'll spot `MaxPhysicalDamages = 10` nested inside `TBaseDamageModuleDescriptor`. That's the unit's health — it doesn't change armor or gun damage.

## Step 2: Write your first NDF patch

Create `YMB/mods/first_mod/config/patch/health.patch.yaml` and paste this **entire file**:

```yaml
configVersion: 4

id: gameplay.health
name: Unit health

enabled: true
scope: prod

targets:
  - file: GameData/Generated/Gameplay/TacticalUnits.ndf
    operations:
      - op: modify
        selector:
          kind: field
          by: path
          value: Descriptor_Unit_M1A1_Abrams_US.ModulesDescriptors.[TBaseDamageModuleDescriptor].MaxPhysicalDamages
        value: ${health}

variables:
  health: 20
```

How to read that selector from left to right:

| Piece | What it targets |
| --- | --- |
| `Descriptor_Unit_M1A1_Abrams_US` | The regular US M1A1 Abrams block |
| `ModulesDescriptors` | Its list of gameplay modules |
| `[TBaseDamageModuleDescriptor]` | The damage/HP module inside that list |
| `MaxPhysicalDamages` | The health field inside that module |

Build a preview:

```powershell
.\YMB.exe build --mod first_mod
```

Open `YMB/.ymb/build/output/GameData/Generated/Gameplay/TacticalUnits.ndf` and search for `export Descriptor_Unit_M1A1_Abrams_US is`. Its active `MaxPhysicalDamages` line now reads `20` (with YMB's comment preserving the original `10` right beside it). Meanwhile `Descriptor_Unit_M1IP_Abrams_US` is still `10`, and your welcome title is still in the preview.

> [!TIP]
> Want to test any variant in-game? Run `.\YMB.exe sync --mod first_mod --yes`, run `GenerateMod.bat` in `MyFirstMod/`, and check the regular M1A1 Abrams in the armory or a fresh skirmish. Skipping `GenerateMod.bat` is a classic way to test yesterday's build twice.

## Step 3: Repeat across two tanks with `forEach`

Copy-pasting the same operation for every tank gets boring fast. **Replace the entire contents** of `config/patch/health.patch.yaml` with:

```yaml
configVersion: 4

id: gameplay.health
name: Unit health

enabled: true
scope: prod

targets:
  - file: GameData/Generated/Gameplay/TacticalUnits.ndf
    operations:
      - forEach:
          - Descriptor_Unit_M1A1_Abrams_US
          - Descriptor_Unit_M1IP_Abrams_US
        as: unit
        do:
          - op: modify
            selector:
              kind: field
              by: path
              value: '${unit}.ModulesDescriptors.[TBaseDamageModuleDescriptor].MaxPhysicalDamages'
            value: ${health}

variables:
  health: 20
```

Run `.\YMB.exe build --mod first_mod`. Now **both** M1A1 and M1IP have `20` HP while every other unit stays vanilla. Inside `do`, `${unit}` holds the current item and `${unitIndex}` holds its 0-based position (`0`, `1`, ...). `forEach` expands into regular operations, so any typo in a unit name fails immediately.

## Step 4: Match by pattern with `bulk`

`forEach` takes a list you hand-write. `bulk` searches the file by conditions and edits every matching block — and lets you require minimum match counts so future WARNO patches can't silently break your rule.

### A. Match the same two tanks

Replace `config/patch/health.patch.yaml` with:

```yaml
configVersion: 4

id: gameplay.health
name: Unit health

enabled: true
scope: prod

targets:
  - file: GameData/Generated/Gameplay/TacticalUnits.ndf
    operations:
      - op: bulk
        match:
          conditions:
            - on: type
              is: equals
              value: TEntityDescriptor
            - on: name
              is: equals
              value:
                - Descriptor_Unit_M1A1_Abrams_US
                - Descriptor_Unit_M1IP_Abrams_US
        expect:
          minBlocks: 2
        edits:
          - field: MaxPhysicalDamages
            set: ${health}
            minChanges: 2

variables:
  health: 20
```

Build and check: identical `20` HP result on both tanks! Notice `field: MaxPhysicalDamages` doesn't need the full dotted path inside `bulk`, and `minBlocks: 2` / `minChanges: 2` guarantee both tanks were actually found and edited.

### B. Wide experiment: give every unit 20 HP

Want to see `bulk` flex? Replace the file with:

```yaml
configVersion: 4

id: gameplay.health
name: Unit health

enabled: true
scope: prod

targets:
  - file: GameData/Generated/Gameplay/TacticalUnits.ndf
    operations:
      - op: bulk
        match:
          conditions:
            - on: type
              is: equals
              value: TEntityDescriptor
            - on: name
              is: startsWith
              value: Descriptor_Unit_
        expect:
          minBlocks: 1
        edits:
          - field: MaxPhysicalDamages
            set: ${health}
            minChanges: 1

variables:
  health: 20
```

Build and check any random unit in the preview (even an infantry squad or truck) — every descriptor starting with `Descriptor_Unit_` that has `MaxPhysicalDamages` just jumped to `20`.

> [!WARNING]
> `minBlocks` is a safety *minimum*, not a maximum brake. Broad `startsWith` rules hit infantry, planes, and logistics too — always check previews before unleashing 20-HP supply trucks on the battlefield.

## Step 5: Reset back to one tank for Lesson 3

Restore the **single-tank patch** from [Step 2](#step-2-write-your-first-ndf-patch) (`health: 20` on `Descriptor_Unit_M1A1_Abrams_US` only) and run `.\YMB.exe build --mod first_mod`.

| Descriptor | Expected preview HP |
| --- | ---: |
| `Descriptor_Unit_M1A1_Abrams_US` | `20` |
| `Descriptor_Unit_M1IP_Abrams_US` | `10` (vanilla) |

### Try it yourself

Intentionally misspell `Descriptor_Unit_M1A1_Abrams_US` (e.g. `Abrams_USS`) and run `build --mod first_mod`. Notice how YMB pinpoints the exact file, line, selector, and fix *before* WARNO ever launches. Fix the typo, rebuild, and move on to [Lesson 3: Make features adjustable](03-settings.md).

← [1. Put your title in WARNO](01-first-build.md) · [Course index](../README.md#beginner-course) · Next: [3. Make features adjustable](03-settings.md) →
