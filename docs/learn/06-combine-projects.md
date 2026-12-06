# 6. Add an optional training project

[All documentation](../README.md#beginner-course)

| Previous | You are here | Next |
| --- | --- | --- |
| [5. Finish the menu and own its assets](05-menu-and-assets.md) | Learn · 6. Add an optional training project | [7. Rebuild, recover, and share your mod](07-maintain-and-share.md) |

**Goal:** Build a second standalone project (`tank_training`) that stacks cleanly on top of `first_mod` — giving the M1A1 Abrams an extra +20% HP (`10 × 1.5 × 1.2 = 18`) while leaving M1IP at `15`.

```mermaid
flowchart LR
    A["Vanilla: M1A1 10 / M1IP 10"] --> B["first_mod: 15 / 15"]
    B --> C["tank_training: 18 / 15"]
    C --> D["One compiled MyFirstMod"]
```

## Step 1: Make `1.5` the portable default

1. In `YMB/mods/first_mod/config/patch/gameplay/health/ymb.patch.yaml`, change `healthMultiplier: 2` to `healthMultiplier: 1.5`.
2. Remove the tutorial's `mods.first_mod` override from `YMB/.ymb/config.yaml` (keep any unrelated settings).
3. Run `.\YMB.exe build --mod first_mod` — both tanks still preview at `15` HP using only the project defaults.

## Step 2: Create `tank_training`

Create `YMB/mods/tank_training/config/ymb.mod.yaml`:

```yaml
version: 3
id: tank_training
name: Tank Training
priority: 1
dependsOn:
  - first_mod
allowWriteToModifiedFiles: true
```

- `dependsOn: [first_mod]` automatically pulls `first_mod` in whenever you select `tank_training`.
- `priority: 1` puts `tank_training` *after* `first_mod` (default `0`).
- `allowWriteToModifiedFiles: true` explicitly authorizes transforming files `first_mod` already edited.

Now create `YMB/mods/tank_training/config/patch/health/ymb.patch.yaml`:

```yaml
version: 3
id: gameplay.training_health
name: Extra M1A1 health
scope: prod
dependsOn:
  - first_mod:gameplay.health
variables:
  trainingMultiplier: 1.2
targets:
  - file: GameData/Generated/Gameplay/TacticalUnits.ndf
    operations:
      - op: bulk
        match:
          conditions:
            - on: name
              is: equals
              value: Descriptor_Unit_M1A1_Abrams_US
        edits:
          - field: MaxPhysicalDamages
            multiply: ${trainingMultiplier}
            minChanges: 1
        expect:
          minBlocks: 1
```

Because this patch declares `first_mod:gameplay.health`, disabling that prerequisite fails fast instead of silently multiplying vanilla `10`. Alphabetical optimism is not a dependency plan.

## Step 3: Explain, build, and inspect

```powershell
.\YMB.exe explain --mod tank_training
.\YMB.exe build --mod tank_training
```

Check `explain`: `first_mod:gameplay.health` runs before `tank_training:gameplay.training_health`. Check `.ymb/build/output/GameData/Generated/Gameplay/TacticalUnits.ndf`:

| Unit descriptor | Vanilla | After `first_mod` | After `tank_training` |
| --- | ---: | ---: | ---: |
| `Descriptor_Unit_M1A1_Abrams_US` | `10` | `15` | `18` |
| `Descriptor_Unit_M1IP_Abrams_US` | `10` | `15` | `15` |

Sync and compile when ready (`.\YMB.exe sync --mod tank_training --yes`, then `GenerateMod.bat`). Both projects merge into the same `MyFirstMod` WARNO mod!

*(Want to switch back to `first_mod` alone later? Recover the shared file first, then sync `first_mod` — see [Lesson 7](07-maintain-and-share.md).)*

### Try it yourself

Bump `trainingMultiplier` to `2` in `tank_training`, predict the result (`30` on M1A1, `15` on M1IP — doubling `first_mod`'s `15`, not vanilla `10`), build to verify, then put `1.2` back so your final preview sits at `18` / `15`. For deeper multi-mod rules, see [Layering & ownership](../advanced/composition.md).

| Previous | You are here | Next |
| --- | --- | --- |
| [5. Finish the menu and own its assets](05-menu-and-assets.md) | Learn · 6. Add an optional training project | [7. Rebuild, recover, and share your mod](07-maintain-and-share.md) |
