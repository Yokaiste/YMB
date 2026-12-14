# Configuration Reference

[All documentation](README.md)

Every YMB YAML file starts with `version: 3`. When a file is invalid, YMB reports its path, line, and a source excerpt with a `^` marker.

## Override precedence

Variables merge in layers. Later layers win; objects merge key by key, and lists are replaced.

1. `readValues` read from WARNO files
2. `mods/<Mod>/config/ymb.mod.yaml` (mod defaults)
3. `mods/<Mod>/config/patch/*.patch.yaml` (patch defaults)
4. Top-level `variables:` in `YMB/ymb.config.yaml` and `YMB/.ymb/config.yaml`
5. `mods.<id>.variables` in either workspace file
6. `mods.<id>.patches.<patchId>.variables` in either workspace file (highest priority)

`YMB/.ymb/config.yaml` is your personal file. It merges over `YMB/ymb.config.yaml` and is kept when you update YMB or a mod.

## Workspace config (`ymb.config.yaml` & `.ymb/config.yaml`)

All keys are optional. The values below are the defaults, except for the example `mods:` block.

```yaml
version: 3
paths:
  gameRoot: ..                     # WARNO mod folder (contains GameData/ and CommonData/)
  baseRoots: [base, base.zip]      # read-only fallback sources, see "Game file lookup"
  sourceMods: mods                 # your mod projects
  workRoot: .ymb/build             # previews and temporary files
  cacheRoot: .ymb/cache            # disposable caches (must stay inside .ymb/)
  recoveryRoot: .ymb/state         # saved originals: keep until recovery is done
  operationLockRoot: .ymb/lock
  stateTransactionRoot: .ymb/transaction
settings:
  workerThreads: null              # null = automatic
  cacheMaxEntries: 512
  cacheMaxBytes: 1073741824        # 1 GiB
  generatorCacheMaxEntriesPerNamespace: 4
  generatorCacheMaxBytesPerNamespace: 268435456   # 256 MiB
  generatorTimeoutSeconds: 120
  memoryBudgetMib: 512
  mergeMaxEstimatedDiffWork: 50000000
  mergeMaxTextBytesPerSide: 4000000
  mergeMaxTextBytesCombined: 6000000
variables: {}
mods:
  ysm:                             # keyed by the project id
    enabled: true
    priority: 10
    allowWriteToModifiedFiles: false
    allowUnsupportedYmb: null      # exact YMB version to accept even if it is outside the mod's `requires`
    ignoreUnknownPatches: false    # true = overrides of unknown patch ids warn (W3) instead of failing
    variables:
      deckSlotCount: 80
    patches:
      ysm.ui.ingame.dark-theme:
        enabled: false
```

## Game file lookup

Write target paths relative to the WARNO mod folder, such as `GameData/Generated/Gameplay/TacticalUnits.ndf`. YMB looks up each file in this order:

1. `GameData/` or `CommonData/` under `paths.gameRoot`. For a file YMB has already synced, it uses the original saved before the first sync, so repeated builds never apply the same edit twice.
2. The read-only sources in `paths.baseRoots`, in order. The default is `[base, base.zip]`. A custom list replaces the default; `baseRoots: []` turns the fallback off.

Each source can be a folder or a ZIP, given as an absolute path or relative to `gameRoot` (by default, the folder that contains `YMB/`). For example, to try a local folder and then a shared archive, add this to `YMB/.ymb/config.yaml`:

```yaml
version: 3
paths:
  baseRoots:
    - base
    - 'D:\WARNO-data\vanilla.zip'
```

YMB finds `GameData/` and `CommonData/` anywhere inside a source, even in subfolders such as `export/GameData/`. If a source has several copies of a file, the least nested one wins.

`sync` only writes to the WARNO mod folder. If a file came from a base, `recover` deletes the copy YMB created. See [recovery and missing backups](guide.md#recovery-and-missing-backups).

## Mod config (`mods/<Mod>/config/ymb.mod.yaml`)

```yaml
version: 3
id: my_mod                       # permanent; used by --mod and in .ymb/config.yaml
name: My Mod
description: Short summary shown in tooling and tooltips
repository: https://github.com/You/MyMod
requires: ">=3.0.0, <4"          # supported YMB versions
enabled: true
priority: 10                     # higher priorities build later
allowWriteToModifiedFiles: false # allow editing files that earlier mods changed
dependsOn: []                    # project ids that must build first
release:
  version: "1.0.0"
  url: https://github.com/You/MyMod/releases/latest/download/MyMod-config.zip    # enables Deploy-<Mod>.exe
  prereleaseUrl: https://github.com/You/MyMod/releases/download/1.1/MyMod-config.zip # optional override; GitHub previews also auto-resolve from url
  include: [LICENSE, NOTICE]     # extra top-level files to package
dependencies:                    # other mods that Deploy-<Mod>.exe can install
  - url: https://github.com/You/BaseMod/releases/latest/download/BaseMod-config.zip
    prereleaseUrl: https://github.com/You/BaseMod/releases/download/1.1/BaseMod-config.zip # optional override
    required: false
    reason: Optional companion mod.
variables:
  modTag: MYM
readValues: {}
localisation: []
generators: []
tempPaths: []
```

## Patch files (`config/patch/*.patch.yaml` or `config/patch/**/ymb.patch.yaml`)

YMB finds both flat `*.patch.yaml` files in `config/patch/` and `ymb.patch.yaml` files in subfolders.

```yaml
version: 3
id: my_mod.feature
name: Feature Name
description: Optional feature summary
scope: prod                   # prod | dev
enabled: true
optional: false               # skip cleanly if a target or selector is missing (unless --require-all)
dependsOn: []                 # local patch id or other_mod:patch_id
variables: {}
readValues:
  baseHealth:
    file: GameData/Generated/Gameplay/TacticalUnits.ndf
    path: Descriptor_Unit_M1A1_Abrams_US.ModulesDescriptors.[TBaseDamageModuleDescriptor].MaxPhysicalDamages
    fallbackPaths: []         # tried in order if `path` is missing
files:
  - op: copy                  # add | copy | replace | remove
    source:
      root: mod               # patch | mod | game | exampleAssets
      path: assets/icon.tgv
    destination: GameData/Assets/2D/Interface/Common/icon.tgv
    expect:
      files: 1
targets: []                   # see ndf-and-expressions.md
localisation:
  - file: GameData/Localisation/${modRootName}/INTERFACE_OUTGAME.csv
    optional: false
    createIfMissing: true
    updateExistingOnly: false
    requireTogether: []       # e.g. [[TOK_A, TOK_B]]: fail if only part of a group exists
    source: assets/strings.csv # optional CSV file, relative to the patch or mod root
    rows:
      MY_TITLE: "${modName}"
generators: []                # see generators.md
tempPaths:
  - scratch                   # removed by `YMB cleanup`
  - path: .ymb/keep-me
    unsafeToRemove: true      # never removed by `YMB cleanup`
```

### Localisation (`localisation:`)

Each entry adds or updates rows in one WARNO CSV file. Tokens are 1 to 10 characters. Several projects can add different tokens to the same new CSV with `createIfMissing: true` without needing `allowWriteToModifiedFiles`; changing the same token from two projects is still a conflict.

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

Available in every `${...}` expression, including paths, values, `localisation:`, and `config/replace/`:

| Variable | Value |
| --- | --- |
| `modId` / `modName` / `modDescription` | The mod's `id`, `name`, and `description` |
| `patchId` / `patchName` / `patchDescription` | The current patch's `id`, `name`, and `description` (empty outside patches) |
| `modRootName` | Name of the WARNO mod folder, such as `MyFirstMod` (used in `GameData/Localisation/${modRootName}/`) |
| `modPersistentRoot` / `modSessionRoot` | The mod's persistent data folder (`config/.ymb/`) and its disposable session folder |
| `config` | The parsed configs: `config.builder` (workspace), `config.mod` (`ymb.mod.yaml`), and `config.patch` (current patch), such as `${config.mod.name}` |

These names are reserved; defining a variable with the same name is an error.

### Static overlay (`config/replace/`)

A file at `mods/<Mod>/config/replace/GameData/...` or `.../CommonData/...` replaces that game file directly. Path segments and `.ndf`/`.csv` files support `${...}` templates (for example, `config/replace/GameData/Localisation/${modRootName}/INTERFACE_OUTGAME.csv`). Prefer per-patch `files:` and `localisation:` so assets switch on and off with their feature.
