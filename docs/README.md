# YMB Documentation

![YMB build cycle: edit your project, build a preview, sync, compile with GenerateMod.bat, then play](assets/build-cycle.svg)

## Beginner course

Build a real WARNO mod from scratch, with no modding or coding experience needed. Each lesson ends with a result you can check in the preview or in game, and builds on the previous one.

| Lesson | What you build and learn |
| --- | --- |
| [**0. Meet your mod folder**](learn/00-warno-basics.md) | How WARNO mods work (`CreateNewMod.bat`, `GenerateMod.bat`), why rules beat hand edits, and a quick look at NDF. |
| [**1. Put your title in WARNO**](learn/01-first-build.md) | Install YMB, run `init first_mod`, change your welcome title, preview, `sync`, and see it in game. |
| [**2. Change unit health**](learn/02-unit-health.md) | Find units with `find`, edit tank HP with `modify`, and scale up with `forEach` and `bulk`. |
| [**3. Make features adjustable**](learn/03-settings.md) | Override variables in `.ymb/config.yaml`, turn features off, and keep experiments in `scope: dev`. |
| [**4. Calculate from current game values**](learn/04-calculations.md) | Read original stats with `readValues` and compute new ones with `${...}` expressions. |
| [**5. Finish the menu and own its assets**](learn/05-menu-and-assets.md) | Patch dependencies (`dependsOn`), `localisation:`, `files:`, and a hands-on `add`/`remove`/`copy` lab. |
| [**6. Add an optional training project**](learn/06-combine-projects.md) | Stack two mods with `priority`, `allowWriteToModifiedFiles`, cross-mod `dependsOn`, and `explain`. |
| [**7. Rebuild, recover, and share your mod**](learn/07-maintain-and-share.md) | Check with `--require-all`, undo with `recover`, survive WARNO updates, and share with `Deploy-<Mod>.exe`. |

## Guides & references

| Guide | What you'll find |
| --- | --- |
| [**User guide & troubleshooting**](guide.md) | Menu shortcuts, the build/sync/recover cycle, WARNO updates, and common errors. |
| [**Configuration**](configuration.md) | Workspace settings, [game file lookup](configuration.md#game-file-lookup), mod and patch files, `files:`, `localisation:`, `readValues`, and `config/replace/`. |
| [**NDF & expressions**](ndf-and-expressions.md) | Selectors, `modify`/`add`/`remove`/`copy`/`bulk`, `forEach`, and every `${...}` helper. |
| [**CLI, JSON & message codes**](cli-and-json.md) | Every command and flag, JSON output, exit codes, message codes, and `Deploy-<Mod>.exe` options. |
| [**Rust generators & releases**](generators.md) | A hands-on Rust generator tutorial, the `ymb-sdk` API, and release packaging with GitHub Actions. |

Need help or want to share your mod? Join the [**YSM Community Discord**](https://discord.gg/33Sqn6dTjf).
