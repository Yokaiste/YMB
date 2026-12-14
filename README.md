<div align="center">

![YMB combines current WARNO data with your rules to rebuild your mod.](docs/assets/showcase.svg)

# YMB · Yokaiste's Mod Builder

**Stop redoing your WARNO mod every time Eugen drops a patch.**

[![Download](https://img.shields.io/badge/Download-Windows%20x64-1b7f79?style=for-the-badge)](https://github.com/Yokaiste/YMB/releases/latest)
[![Docs](https://img.shields.io/badge/Docs-Read%20the%20Guides-2c5282?style=for-the-badge)](docs/README.md)
[![Discord](https://img.shields.io/badge/Community-Discord-5865F2?style=for-the-badge)](https://discord.gg/33Sqn6dTjf)

</div>

---

## Why YMB?

Describe *what* you change in small YAML rules instead of editing game files by hand. When Eugen patches the game, update your mod data and run **build**: YMB reapplies your rules and points out any that no longer match.

Your mod folder only needs the files you change. YMB reads the originals from `GameData/` and `CommonData/`, and falls back to [`base/` and `base.zip`](docs/configuration.md#game-file-lookup) for anything missing.

```yaml
# mods/my_mod/config/patch/armor.patch.yaml
version: 3
id: my_mod.armor
name: Tank Armor Tuning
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

## Highlights

| Feature | Why it matters |
| --- | --- |
| **Preview → sync → recover** | `build` saves a preview without touching WARNO. `sync` backs up the originals and applies your changes. `recover` puts everything back. |
| **Small, readable patches** | One `*.patch.yaml` per feature. Edit one unit or hundreds at once with `bulk`, and add WARNO text with `localisation:`. |
| **Personal settings that survive updates** | Change any mod variable or turn patches on and off in `.ymb/config.yaml`. |
| **Mods that stack** | Combine several mods with explicit `priority` and `allowWriteToModifiedFiles`. |
| **Optional Rust generators** | Write procedural content with `ymb-sdk`. Players get precompiled binaries and never need Rust. |
| **One-click installer** | Ship a single `Deploy-<Mod>.exe` that downloads, verifies, and installs your mod. |

## Built with YMB

- [**Yokaiste's Sandbox Mod (YSM)**](https://github.com/Yokaiste/YSM) — Sandbox expansion with unlocked rosters, nuclear bombers, a dark HUD theme, and Zombie Horde divisions.
- [**WARNO Tactical Overhaul (WTO)**](https://github.com/Yokaiste/WTO) — Reworked engagement ranges, optics, movement, and weapon timing. Plays on its own or on top of YSM.

## Documentation

Start at [**docs/README.md**](docs/README.md):

- [Beginner course (lessons 0–7)](docs/learn/00-warno-basics.md) — From vanilla WARNO to a real multi-project mod
- [User guide & troubleshooting](docs/guide.md) — Menu, build, sync, recover, and common fixes
- [Configuration](docs/configuration.md) — Workspace, mod, patch, file, and localisation settings
- [NDF & expressions](docs/ndf-and-expressions.md) — Selectors, operations, `bulk`, `forEach`, and `${...}` helpers
- [CLI, JSON & message codes](docs/cli-and-json.md) — Commands, flags, exit codes, and `Deploy-<Mod>.exe`
- [Rust generators & releases](docs/generators.md) — `ymb-sdk`, a hands-on generator tutorial, and packaging

## License & Community

YMB is source-available under its [custom license](LICENSE). Public mods built with YMB must credit YMB with a working link; redistributing YMB itself requires written permission. See [NOTICE](NOTICE) for third-party notices.

Questions or WARNO edge cases? Join the [**YSM Community Discord**](https://discord.gg/33Sqn6dTjf).
