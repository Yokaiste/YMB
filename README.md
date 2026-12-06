<div align="center">

![YMB combines current WARNO data with your rules to rebuild your mod.](docs/assets/showcase.svg)

# YMB · Yokaiste's Mod Builder

**Stop redoing your WARNO mod every time Eugen drops a patch.**

[![Download](https://img.shields.io/badge/Download-Windows%20x64-1b7f79?style=for-the-badge)](https://github.com/Yokaiste/YMB/releases/latest)
[![Course & Docs](https://img.shields.io/badge/Zero--to--Mod-Docs-2c5282?style=for-the-badge)](docs/README.md)
[![Discord](https://img.shields.io/badge/Community-Discord-5865F2?style=for-the-badge)](https://discord.gg/33Sqn6dTjf)

</div>

---

## The problem you already hate

You tweak a handful of tanks in `TacticalUnits.ndf`. Next Tuesday, WARNO patches the file. Now you have 80,000 lines of diff and an exciting evening of playing spot-the-difference by hand.

**YMB flips that.** Instead of keeping bloated copies of vanilla game files, you keep tiny, readable YAML rules describing *what* you changed. When WARNO updates, hit **build** — YMB reapplies your mod onto fresh game data in seconds. If Eugen renamed or removed something you depended on, YMB points straight at the exact line with a `^` arrow instead of crashing in-game.

### What a mod actually looks like

```yaml
# mods/first_mod/config/patch/gameplay/health/ymb.patch.yaml
version: 3
id: gameplay.health
name: Tank Armor Tuning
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
```

Six readable lines instead of copying a 30 MB NDF file. Need to rebalance 400 weapons at once? One `bulk` rule with safety match counts does the whole roster.

---

## Interactive, safe, and hard to break

Double-click `YMB.exe` — no memorising flags, no separate runtime, no compiler needed.

```text
  ╭─ Yokaiste's Mod Builder 2.1.0 ────────────────────────────────────────╮
  │ WARNO mod   D:\SteamLibrary\...\WARNO\Mods\MyMod                      │
  │ Selection   2 projects · 14 patches                                   │
  │ Applied     19 tracked files · preview ready                          │
  │ Next        Preview ready — run sync to apply, then GenerateMod.bat.  │
  ╰───────────────────────────────────────────────────────────────────────╯

  Build & play ───────────────────────────────────────
  ▸ [1] build      Build a safe preview without touching WARNO
    [2] sync       Build, back up originals, and apply to WARNO
    [3] validate   Verify rules & syntax without saving files
    [4] recover    Restore tracked files back to vanilla
```

| What you get | Why it matters |
| --- | --- |
| **Arrow-key TUI + `:` command palette** | Navigate with arrows, toggle mods with checkboxes, or press `:` to run full CLI commands. |
| **Safe preview → sync → recover** | `build` never touches WARNO. `sync` backs up vanilla originals automatically. `recover` puts everything back byte-for-byte. |
| **Personal overrides without breaking updates** | Tweak any mod's variables or disable any patch in `.ymb/config.yaml` — your settings survive mod updates. |
| **Layer multiple mods cleanly** | Run compatible projects together with explicit priority, conflict previews, and automatic merging. |
| **Optional Rust generators** | Need heavy procedural generation? Write a native Rust generator with the bundled SDK — players run your precompiled binary without installing Rust. |
| **One-click Deploy installers** | Package your mod into a standalone `Deploy-<Mod>.exe` that downloads dependencies, verifies SHA-256 checksums, and installs cleanly. |

> [!TIP]
> **Built for humans, scripts, and AI.** Every command supports `--dry-run`, `--verbose`, and clean `--json` output. Built-in `find` searches WARNO NDF objects without opening giant files in Notepad, and `explain` tells you exactly why every patch ran or got skipped.

---

## Built with YMB

| Project | What it does |
| --- | --- |
| [**Yokaiste's Sandbox Mod (YSM)**](https://github.com/Yokaiste/YSM) | Massive sandbox expansion: unlocked rosters, nuclear aircraft, cheat/sandbox toys, custom dark theme, and full Zombie Horde divisions. |
| [**WARNO Tactical Overhaul (WTO)**](https://github.com/Yokaiste/WTO) | Reworked weapon roles, ballistics, optics, stealth, and movement pacing — playable standalone or stacked right on top of YSM. |

---

## Go from zero to a playable mod

Never touched a mod or written a line of code? Perfect. Our interactive course walks you from an empty WARNO mod folder to a real, customizable mod: custom menu title, tuned tanks, bulk roster rules, player-editable settings, assets, and multi-mod stacking.

- [**Start the beginner course**](docs/README.md#beginner-course) — zero programming required
- [**Everyday guides**](docs/README.md#everyday-guides) — build, sync, update, recover, troubleshoot
- [**References & advanced**](docs/README.md#reference) — YAML config, NDF patches, expressions, Rust generators, CI automation

---

## License & community

YMB is source-available under its [custom license](LICENSE). Build, share, or sell mods freely, and modify your own private copy. Public mods built with YMB must credit YMB with a working link; redistributing YMB itself requires written permission. See [NOTICE](NOTICE) (and `THIRD_PARTY_NOTICES.md` in releases) for bundled software notices.

Stuck, curious, or found a weird WARNO edge case? Drop into the [**YSM Community Discord**](https://discord.gg/33Sqn6dTjf).
