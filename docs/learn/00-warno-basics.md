# 0. Meet your mod folder

[All documentation](../README.md#beginner-course)

| Previous | You are here | Next |
| --- | --- | --- |
| [Beginner course](../README.md#beginner-course) | Learn · 0. Meet your mod folder | [1. Put your title in WARNO](01-first-build.md) |

Over the next 7 short lessons, you'll build a real tank-tuning mod from scratch: your own welcome-screen title, tougher Abrams tanks, adjustable local settings, live game-value math, feature-owned assets, and a stackable add-on mod. **No modding or coding background needed.** (If you ever want to write Rust generators later, that's a separate optional [advanced track](../README.md#advanced).)

## How WARNO mods actually work

WARNO stores units, weapons, and menus as text files (`.ndf`) and spreadsheets (`.csv`), then compiles them into a binary mod with `GenerateMod.bat`. Editing a text file alone does nothing in-game until WARNO compiles it — yes, there is a compile button standing between you and your completely reasonable 20-HP Abrams.

| Term | Plain-English meaning | In this course |
| --- | --- | --- |
| **WARNO mod folder** | Created by WARNO's `CreateNewMod.bat`; holds `GameData/`, `CommonData/`, and `GenerateMod.bat` | `WARNO/Mods/MyFirstMod/` |
| **Mod project** | Your small, clean folder of YMB rules and assets | `MyFirstMod/YMB/mods/first_mod/` |
| **Patch** | One toggleable feature inside your project | `gameplay.health` |
| **NDF** | WARNO's text format for objects and properties | `TacticalUnits.ndf` |
| **Descriptor** | One named block describing a unit, weapon, or UI element | `Descriptor_Unit_M1A1_Abrams_US` |
| **Localisation** | UI text stored in a `.csv` under short keys | Your custom menu title |
| **Preview** | Safe copy of built files so you can inspect before touching WARNO | `YMB/.ymb/build/output/` |

```mermaid
flowchart LR
    A["Fresh WARNO data"] --> C["YMB build"]
    B["Your YAML rules + assets"] --> C
    C --> D["Inspect preview"]
    D --> E["YMB sync"]
    E --> F["GenerateMod.bat"]
    F --> G["Enable MyFirstMod in WARNO"]
```

## Why rules beat hand-editing game files

| Task | Editing WARNO files by hand | With YMB |
| --- | --- | --- |
| Buff two tanks | Hunt them down and hope you remember every edit | Keep 6 lines of YAML in one patch |
| WARNO drops a patch | Diff an 80,000-line file by hand | Re-run `build`; YMB flags anything Eugen renamed |
| Test a new balance number | Edit again and lose track of versions | Change one number in `.ymb/config.yaml` and rebuild |
| Undo everything | Dig for backups and guess which files you touched | Run `recover` to restore vanilla bytes automatically |

## A 30-second tour of NDF

Here's a shortened peek at what a unit looks like inside `TacticalUnits.ndf` (just for reading — don't paste this over a game file):

```ndf
export Descriptor_Unit_M1A1_Abrams_US is TEntityDescriptor
(
    ModulesDescriptors = [
        TBaseDamageModuleDescriptor
        (
            MaxPhysicalDamages = 10
        ),
    ]
)
```

| Piece | What it means |
| --- | --- |
| `Descriptor_Unit_M1A1_Abrams_US` | Unique ID for one exact unit variant |
| `TEntityDescriptor` | Object type |
| `( ... )` | Object fields (`Field = Value`) |
| `[ ... ]` | A list of items (separated by commas) |
| `MaxPhysicalDamages` | Hit points — despite sounding like an insurance form |
| `~/SomeName` | Reference pointing to another NDF object |
| `//` or `/* ... */` | Comments ignored by the game |

YMB configs use **YAML**: indent with **spaces** (never tabs), write `key: value`, and use `-` for list items. Save files as UTF-8.

> [!TIP]
> Turn on **File name extensions** in Windows File Explorer (**View → Show → File name extensions**) so `ymb.patch.yaml` never silently becomes `ymb.patch.yaml.txt`. That invisible `.txt` has claimed more hours than any balance patch.

## What you need before Lesson 1

- **WARNO** installed via Steam (leave `WARNO/Mods/ModData/` untouched — it's WARNO's clean master template).
- **Any plain text editor** (VS Code, Notepad++, or Notepad).
- **Windows Terminal / PowerShell** — tip: open any folder in File Explorer, click the address bar, type `powershell`, and hit Enter to open a terminal right inside that folder.

### Quick check

After you run `build`, which file should you edit to change a tank's HP: your patch under `mods/first_mod/config/`, or the built file in `.ymb/build/output/`?

<details>
<summary>Check your answer</summary>

Always edit your patch under `mods/first_mod/config/`. Every `build` replaces `.ymb/build/output/` from scratch. And leave `.ymb/state/` alone — that's where YMB keeps your vanilla backups for `recover`.

</details>

| Previous | You are here | Next |
| --- | --- | --- |
| [Beginner course](../README.md#beginner-course) | Learn · 0. Meet your mod folder | [1. Put your title in WARNO](01-first-build.md) |
