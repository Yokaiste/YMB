# YMB documentation

| Previous | You are here | Next |
| --- | --- | --- |
| [About YMB](../README.md) | Documentation | [0. Meet your mod folder](learn/00-warno-basics.md) |

Start from an empty WARNO mod folder and finish with a real, playable tank-tuning mod — custom menu title, buffed tanks, player-editable settings, feature-owned assets, and a stackable add-on. **Zero programming or Rust needed.**

![From project edits to a playable WARNO mod](assets/build-cycle.svg)

[Beginner course](#beginner-course) · [Everyday guides](#everyday-guides) · [Reference](#reference) · [Advanced](#advanced) · [Further reading](#further-reading)

## Beginner course

Work through Lessons 0–7 in order using the same project (`first_mod`). Each lesson gives you one clean edit, the exact result to check, and a quick experiment so everything clicks. Use the interactive `YMB.exe` menu or copy-paste the PowerShell commands inside `YMB/`.

| Lesson | What you'll build |
| --- | --- |
| [0. Meet your mod folder](learn/00-warno-basics.md) | How WARNO mods, NDF files, and YMB's build cycle fit together |
| [1. Put your title in WARNO](learn/01-first-build.md) | Create `MyFirstMod`, spin up `first_mod`, and see your title in-game |
| [2. Change unit health](learn/02-unit-health.md) | Buff the M1A1 Abrams, loop across two tanks, and run a bulk roster edit |
| [3. Make features adjustable](learn/03-settings.md) | Personal local overrides, feature switches, and `dev` scope |
| [4. Calculate from current game values](learn/04-calculations.md) | Scale units automatically from live vanilla values (survives game patches) |
| [5. Finish the menu and own its assets](learn/05-menu-and-assets.md) | Resize your title, add a tooltip, move CSVs under the patch, try `add`/`remove`/`copy` |
| [6. Add an optional training project](learn/06-combine-projects.md) | Stack a second mod (`tank_training`) on top of `first_mod` with explicit order |
| [7. Rebuild, recover, and share your mod](learn/07-maintain-and-share.md) | Undo cleanly, survive WARNO updates, and package your project for others |

## Everyday guides

Already have a mod project? Jump right here.

| Guide | What it solves |
| --- | --- |
| [Build, apply, and play](guides/build-and-play.md) | Interactive menu, previews, filters, syncing, and compiling |
| [Update, undo, and clean up](guides/update-and-recover.md) | Roll back changes, survive WARNO patches, and reclaim disk space |
| [Find and fix a failed change](guides/troubleshooting.md) | Pinpoint what broke and fix it fast |

## Reference

Exact schemas, syntax, CLI options, and diagnostic codes.

| Page | Covers |
| --- | --- |
| [NDF selectors and operations](references/ndf-patches.md) | Selectors, `modify`/`add`/`remove`/`copy`/`bulk`/`forEach`, value types |
| [Project files, settings, and assets](references/configuration.md) | `ymb.mod.yaml`, `ymb.patch.yaml`, `ymb.config.yaml`, overrides, assets, limits |
| [Variables, expressions, and helpers](references/expressions.md) | `${...}` math, built-in variables, helper functions, and `readValues` |
| [Generator SDK and execution](references/generators.md) | **Coding reference.** Rust SDK API, streaming output, regions, tests, caching |
| [Commands and JSON output](references/commands.md) | Interactive TUI, CLI flags, exit codes, and JSON v5 contract |
| [Errors, warnings, and message codes](references/message-codes.md) | Complete `E*` / `W*` / `I*` code table and JSON diagnostics format |
| [Executable plugin protocol](references/plugin-protocol.md) | **Coding reference.** Wire framing, handshake, calls, and payload checks |

## Advanced

Ready to level up beyond YAML? All optional.

| Page | Who it's for |
| --- | --- |
| [Write and test a health generator](advanced/health-generator.md) | **Rust lesson.** Build a native Rust generator + tests (finish the beginner course first) |
| [Use YMB from scripts and AI tools](advanced/automation.md) | **Scripting guide.** PowerShell + `--json` automation without fragile text parsing |
| [Layering, ownership, and large projects](advanced/composition.md) | Multi-mod ordering, conflict resolution, persistent identities, and performance |
| [Recovery records and interrupted writes](advanced/recovery.md) | Backup manifests, operation locks, atomic journals, and rollback safety |
| [Package and share your mod](advanced/mod-releases.md) | Build ZIPs, standalone `Deploy-<Mod>.exe` installers, and GitHub Releases |

## Further reading

Looking for WARNO's own PDFs, PowerShell/YAML basics, optional Rust primers, or the Discord? See [Further reading and help](resources.md).

| Previous | You are here | Next |
| --- | --- | --- |
| [About YMB](../README.md) | Documentation | [0. Meet your mod folder](learn/00-warno-basics.md) |
