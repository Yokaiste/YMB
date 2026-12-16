# Configuration Reference

[All documentation](README.md)

Every YMB YAML file starts with `configVersion: 4` on its own block at the top. All other keys (except `id`) support `${...}` expressions. When a file is invalid, YMB reports its path, line, and a source excerpt with a `^` marker.

## Override precedence

Variables merge in layers. Later layers win; objects merge key by key, and lists are replaced.

1. `readValues` read from WARNO files
2. `mods/<Mod>/config/mod.yaml` (mod defaults)
3. `mods/<Mod>/config/patch/*.patch.yaml` or `patch.yaml` (patch defaults)
4. Top-level `variables:` in `YMB/ymb.yaml` and `YMB/.ymb/config.yaml`
5. `mods.<id>.variables` in either workspace file
6. `mods.<id>.patches.<patchId>.variables` in either workspace file (highest priority)

`YMB/.ymb/config.yaml` is your personal file. It merges over `YMB/ymb.yaml` and is kept when you update YMB or a mod.

## Workspace config (`ymb.yaml` & `.ymb/config.yaml`)

All keys are optional. The values below are the defaults, except for the example `mods:` block.

```yaml
configVersion: 4

paths:
  gameDir: ..                      # WARNO mod folder (contains GameData/ and CommonData/)
  baseSources: [base, base.zip]    # read-only fallback sources, see "Game file lookup"
  modsDir: mods                    # your mod projects
  workDir: .ymb/build              # previews and temporary files
  cacheDir: .ymb/cache             # disposable caches (must stay inside .ymb/)
  backupDir: .ymb/backups          # saved originals: keep until restore is done
  lockDir: .ymb/lock
  journalDir: .ymb/journal

settings:
  workerThreads: null              # null = automatic
  memoryBudgetMib: 512
  cache:
    maxEntries: 512
    maxBytes: 1073741824           # 1 GiB
  generator:
    timeoutSeconds: 120
    cacheMaxEntries: 4
    cacheMaxBytes: 268435456       # 256 MiB
  merge:
    maxDiffWork: 50000000
    maxSideBytes: 4000000
    maxCombinedBytes: 6000000

mods:
  ysm:                             # keyed by the project id
    enabled: true
    priority: 10
    allowLayering: false
    allowUnsupportedYmb: null      # exact YMB version to accept even if outside the mod's `ymbVersion`
    ignoreUnknownPatches: false    # true = overrides of unknown patch ids warn (W3) instead of failing
    patches:
      ysm.ui.ingame.dark-theme:
        enabled: false
    variables:
      deckSlotCount: 80

variables: {}
```

## Game file lookup

Write target paths relative to the WARNO mod folder, such as `GameData/Generated/Gameplay/TacticalUnits.ndf`. YMB looks up each file in this order:

1. `GameData/` or `CommonData/` under `paths.gameDir`. For a file YMB has already synced, it uses the original saved before the first sync, so repeated builds never apply the same edit twice.
2. The read-only sources in `paths.baseSources`, in order. The default is `[base, base.zip]`. A custom list replaces the default; `baseSources: []` turns the fallback off.

Each source can be a folder or a ZIP, given as an absolute path or relative to `gameDir` (by default, the folder that contains `YMB/`). For example, to try a local folder and then a shared archive, add this to `YMB/.ymb/config.yaml`:

```yaml
configVersion: 4

paths:
  baseSources:
    - base
    - 'D:\WARNO-data\vanilla.zip'
```

YMB finds `GameData/` and `CommonData/` anywhere inside a source, even in subfolders such as `export/GameData/`. If a source has several copies of a file, the least nested one wins.

`sync` only writes to the WARNO mod folder. If a file came from a base, `restore` deletes the copy YMB created. See [restoring backups and missing originals](guide.md#restoring-backups-and-missing-originals).

## Mod config (`mods/<Mod>/config/mod.yaml`)

```yaml
configVersion: 4

id: my_mod                         # permanent; used by --mod and in .ymb/config.yaml
name: My Mod
version: "1.0.0"                   # SemVer version
description: Short summary shown in tooling and tooltips
repository: https://github.com/You/MyMod
ymbVersion: ">=3.1.0, <4"          # supported YMB versions

enabled: true
priority: 10                       # higher priorities build later
allowLayering: false               # allow editing files that earlier mods changed
buildAfter: []                     # project ids that must build first

localisation: []
generators: []
tempPaths: []

release:
  url: "${mod.repository}/releases/download/${majorMinor(mod.version)}/MyMod-config.zip" # enables Deploy-<Mod>.exe
  prereleaseUrl: "${mod.repository}/releases/download/1.1/MyMod-config.zip"              # optional override; GitHub previews also auto-resolve from url
  include: [LICENSE, NOTICE]       # extra top-level files to package
  dependencies:                    # other mods that Deploy-<Mod>.exe can install
    - url: https://github.com/You/BaseMod/releases/latest/download/BaseMod-config.zip
      prereleaseUrl: https://github.com/You/BaseMod/releases/download/1.1/BaseMod-config.zip # optional override
      required: false
      reason: Optional companion mod.

readValues: {}
variables:
  modTag: MYM
```

## Patch files (`config/patch/*.patch.yaml` or `config/patch/**/patch.yaml`)

YMB finds both flat `*.patch.yaml` files in `config/patch/` and `patch.yaml` files in subfolders.

```yaml
configVersion: 4

id: my_mod.feature
name: Feature Name
description: Optional feature summary

enabled: true
scope: prod                        # prod (default) | dev
optional: false                    # skip cleanly if a target or selector is missing (unless --require-all)
buildAfter: []                     # local patch id or other_mod:patch_id

targets: []                        # see ndf-and-expressions.md
files:
  - op: copy                       # add | copy | replace | remove
    source:
      root: mod                    # patch | mod | game | exampleAssets
      path: assets/icon.tgv
    destination: GameData/Assets/2D/Interface/Common/icon.tgv
    expect:
      files: 1
localisation:
  - file: GameData/Localisation/${mod.folder}/INTERFACE_OUTGAME.csv
    optional: false
    createIfMissing: true
    updateExistingOnly: false
    requireTogether: []            # e.g. [[TOK_A, TOK_B]]: fail if only part of a group exists
    source: assets/strings.csv     # optional CSV file, relative to the patch or mod root
    rows:
      MY_TITLE: "${mod.name}"
generators: []                     # see generators.md
tempPaths:
  - scratch                        # removed by `YMB clean`
  - path: .ymb/keep-me
    protected: true                # never removed by `YMB clean`

readValues:
  baseHealth:
    file: GameData/Generated/Gameplay/TacticalUnits.ndf
    path: Descriptor_Unit_M1A1_Abrams_US.ModulesDescriptors.[TBaseDamageModuleDescriptor].MaxPhysicalDamages
    fallbackPaths: []              # tried in order if `path` is missing
variables: {}
```

### Localisation (`localisation:`)

Each entry adds or updates rows in one WARNO CSV file. Tokens are 1 to 10 characters. Several projects can add different tokens to the same new CSV with `createIfMissing: true` without needing `allowLayering`; changing the same token from two projects is still a conflict.

### File operations (`files:`)

| `op` | Behavior |
| --- | --- |
| `add` | Copy file(s) from `source` to `destination`; fails if the destination exists |
| `copy` | Copy file(s) from `source` to `destination`, creating or overwriting |
| `replace` | Overwrite the file at `destination`; fails if it doesn't exist |
| `remove` | Remove the file or folder at `target:` (`W10` if it is already absent) |

- `.ndf` files copied from `root: patch` or `root: mod` support `${...}` templates and are syntax-checked.
- `root: game` uses [game file lookup](#game-file-lookup). `root: exampleAssets` reads from `WARNO/Mods/ExampleAssets`. Both copy the files unchanged.

### Built-in variables

Available in every `${...}` expression, including config keys, paths, values, `localisation:`, and `config/replace/`:

| Namespace | Fields |
| --- | --- |
| `ymb` | `ymb.version` — running YMB version (for example, `"3.1.0"`) |
| `mod` | `mod.id`, `mod.name`, `mod.version`, `mod.description`, `mod.repository`, `mod.folder` (WARNO mod folder name, such as `MyFirstMod`), `mod.dataDir` (`config/.ymb/`), `mod.sessionDir` (`.ymb/sessions/<id>/`) |
| `patch` | `patch.id`, `patch.name`, `patch.description` (empty strings outside patches) |
| `config` | Resolved configs: `config.ymb` (workspace), `config.mod` (`mod.yaml`), and `config.patch` (current patch), such as `${config.mod.priority}` |

These four top-level names (`ymb`, `mod`, `patch`, `config`) are reserved; defining a variable with the same name is an error.

### Static overlay (`config/replace/`)

A file at `mods/<Mod>/config/replace/GameData/...` or `.../CommonData/...` replaces that game file directly. Path segments and `.ndf`/`.csv` files support `${...}` templates (for example, `config/replace/GameData/Localisation/${mod.folder}/INTERFACE_OUTGAME.csv`). Prefer per-patch `files:` and `localisation:` so assets switch on and off with their feature.
