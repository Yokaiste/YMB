# Commands and JSON output

[All documentation](../README.md#reference)

| Previous | You are here | Next |
| --- | --- | --- |
| [Generator SDK and execution](generators.md) | Reference · 5/7 · Commands and JSON output | [Errors, warnings, and message codes](message-codes.md) |

Run `ymb --help` to list commands or `ymb COMMAND --help` to see the options for one command.

[Commands](#commands) · [Filters and write options](#filters-and-write-options) · [Interactive menu](#interactive-menu) · [Rust setup](#rust-setup) · [JSON contract](#json-contract) · [Option availability](#option-availability)

## Commands

| Command                  | Result                                                                                                                 |
| ------------------------ | ---------------------------------------------------------------------------------------------------------------------- |
| init --id ID --name NAME | Creates a starter project without overwriting an existing folder                                                       |
| doctor                   | Inspects roots, tracked files, checksums, locks, and pending recovery                                                  |
| list                     | Lists selected projects and patches; add `--verbose` for generator details                                             |
| explain                  | Explains enabled states, scope, filters, and required dependencies                                                     |
| find                     | Searches original NDF objects in selected targets or named files                                                        |
| validate                 | Runs patches, generators, tests, and final syntax checks without saving authored writes                                |
| build                    | Saves a complete local preview and successful generator-owned writes                                                   |
| release                  | Saves project archives and eligible deploy EXEs in each project's dist folder                                          |
| generators               | Generates or updates managed generator `Cargo.toml` files from `ymb.cargo.toml`, `ymb.mod.yaml`, and current YMB config |
| sync                     | Saves the local preview and originals, then applies files and deletions                                                |
| recover                  | Restores selected whole files from saved originals                                                                     |
| cleanup                  | Deletes disposable work, selected mods' session caches, and configured temporary paths; retains mod persistent storage |
| install-rust             | Downloads and verifies portable Rust from official sources in .ymb/engine                                              |

Release files stay in local `dist` folders. YMB never uploads files, pushes Git changes, or creates GitHub releases. The separate GitHub workflow handles uploads.

Doctor reports external edits and pending recovery as error findings. It inspects without restoring files. Check `diagnosticCounts.error` as well as command status when using JSON.

## Filters and write options

| Option          | Behavior                                                                                       |
| --------------- | ---------------------------------------------------------------------------------------------- |
| --mod           | Id or project name; repeat to select several                                                   |
| --patch         | Id, name, or modId:patchId; repeat to select several                                           |
| --scope prod    | Normal patches                                                                                 |
| --scope dev     | Normal and development patches                                                                 |
| --ymb-path PATH | Another builder installation                                                                   |
| --verbose       | Detailed human reports; plain progress on stderr when combined with `--json`                   |
| --no-cache      | Bypass result-cache reads and writes; Cargo still reuses compilation                           |
| --require-all   | Fail if an optional patch is missing                                                           |
| --dry-run       | Run checks without saving a preview, authored files, or game changes; generators still execute |

Filters ignore case. Repeated filters work before and after the command name. Configuration keys under `mods` and `patches` use the exact ids from the project. YMB includes required dependencies even when a filter omits them.

Build, validate, sync, release, generators, cleanup, and searches of selected targets reject unknown filters with E1 and keep the previous preview. A patch filter must match a patch in the selected projects or their required dependencies. List and explain warn about unmatched filters and expose `unmatchedFilters` in JSON. An explicit `find --file` searches those files without project discovery.

If the projects folder is missing or contains no projects, build, validate, and sync stop. Check the folder shown in the error. To undo an installation after removing the project files, use `recover`.

Recovery matches filters against the contributors saved at sync. Each patch filter must match a tracked contribution from a selected project. If any filter misses, recovery stops before restoring files. With no tracked files, recovery succeeds without changes. Run `doctor --verbose` to see file paths and contributor ids. Older records may have ids only.

Sync refuses to remove excluded contributors from a shared tracked file. Include every contributor in the sync selection, or recover the shared files before syncing a different combination. Disabling a feature and syncing its whole project still removes that feature's output.

Sync, recover, and cleanup require --yes outside an interactive session. Interactive confirmation lists the effects first. Its [Y/N] prompt accepts Y or yes, ignoring case; any other answer, empty line, or closed input cancels.

Dry runs show affected files and folders. A sync dry run also lists originals it would restore and previously added files it would remove. Add `--verbose` to see every path.

> [!WARNING]
> `--reset-changed` discards external edits to tracked files. Save those edits first. Before `cleanup --all`, recover tracked files and move any personal backups out of the recovery folder.

## Interactive menu

Run `YMB.exe` without arguments in a terminal (or double-click it) for the arrow-key TUI dashboard. Projects, scope, verbosity, and dry-run stay active until you change them.

| Control / Input | Result |
| --- | --- |
| `↑` / `↓` (`k` / `j`) + `Enter` | Move through actions and run the highlighted item |
| `1`–`9`, `A`–`G`, `T`, `H`, `R`, `0` | Jump straight to a command by shortcut (case-insensitive) |
| `[B] projects` | Interactive **Space** checkbox picker (`A` toggles all/none, `Enter` saves) |
| `[C] scope` / `[D] details` / `[T] dry-run` | Toggle normal vs `dev` scope, compact vs verbose output, or dry-run mode |
| `:` / `/` / `Tab` | Open the inline CLI command prompt for full commands & flags (e.g. `build --mod wto --dry-run`) |
| `Esc` / `q` / `0` | Quit YMB |

In the `:` command palette (and non-TTY fallback), shortcuts, full command names, unique prefixes (`bu`, `--mo`, `--sc`), and quoted values with spaces all work identically to CLI invocation. Action options apply once without mutating your saved menu preferences.

### Reading the display

The rounded status card shows your WARNO mod path, active project/patch selection (plus dry-run badge), tracked file count, preview state, and suggested next step.

| Rich mark | Plain mark | Meaning |
| --- | --- | --- |
| `✔` | `[OK]` | Stage finished (with duration) |
| `⠋`…`⠏` | `[/]` | Active stage with determinate progress bar |
| `✖` | `[!]` | Failed attempt |
| `○` | `[ ]` | Upcoming stage |

Errors show inline source excerpts with `^` carets even in compact mode, fuzzy `"Did you mean ...?"` filter hints, structured `Current`/`Incoming` conflict contributors, and `+N more` counts when grouped. Toggle `[D]` or pass `--verbose` for full inventories, file sizes, and performance metrics.

`NO_COLOR` disables ANSI color; `TERM=dumb` or piped output switches cleanly to plain ASCII.

## Rust setup

Use `[R] install-rust` to check or set up Rust. If a generator needs a compiler and YMB cannot find one, the menu offers automatic setup, manual installation, or cancellation. Patches and precompiled generators work without Rust.

| Invocation                      | Effect                                                                        |
| ------------------------------- | ----------------------------------------------------------------------------- |
| `--install-rust` with an action | Set up portable Rust if a generator or release installer needs it |
| `--install-rust` alone          | Install directly                                                              |
| `install-rust --json`           | Install directly without prompts                                              |
| `--yes` alone                   | Confirm writes; does not authorize installing Rust                            |

Setup leaves system PATH and the default Rust toolchain unchanged. Explicit installation rejects `--dry-run`, and `--dry-run` with `--install-rust` never installs Rust.

```powershell
.\YMB.exe install-rust --json
.\YMB.exe build --mod my_mod --install-rust --json
```

## Command examples

    .\YMB.exe find --file GameData/Generated/Gameplay/TacticalUnits.ndf --name infantry --limit 20
    .\YMB.exe find --file GameData/Generated/Gameplay/TacticalUnits.ndf --type TEntityDescriptor --field ClassNameForDebug=Unit_M1A1
    .\YMB.exe sync --mod pack_a --mod pack_b --dry-run --json

Use `find --file` without `--mod`, `--patch`, or `--scope`. It opens the named files without loading projects. A project search skips missing optional targets and shows a warning. Both searches read the original game data, including YMB's saved originals for synced files.

`find --field "Name=Text"` matches the exact direct field name and searches its written value for text, ignoring case. Spaces around `=` are allowed. It does not search nested fields.

Each file is searched once, including when repeated paths differ in letter case or use `./`.

## JSON contract

`--json` writes one document to stdout and disables prompts. It works before or after the command, with help, and with parse errors. Add `--verbose` to show plain progress on stderr. Build, validate, and sync also show NDF targets and generator work. Parse stdout for the result.

Reported Windows paths omit the extended-length prefix when an ordinary path has the same meaning and fits the Windows path limit. Long paths and names that require the prefix retain it. Internal file operations continue to use the resolved paths.

When compilation needs Rust, unattended commands return E38, exit code 1, and
`status: error`, with requiredVersion, installCommand, and installOption in the
diagnostic. `--install-rust` installs and retries the same action. Installation
failure returns E39. The previous preview remains available in either case.

| Envelope field | Contents |
| --- | --- |
| `schemaVersion`, `ymbVersion`, `command`, `status`, `exitCode` | Contract version, app version, command, `ok`/`error` outcome, and exit status (`0`, `1`, or `2`) |
| `durationMs`, `selection` | Elapsed milliseconds (always present) and effective selection options (on executed commands) |
| `formats`, `sourceCompilerRequirement` | Config, plugin, cache, state, and journal format versions plus minimum Rust version |
| `data` | Structured results on `ok` responses |
| `errors` | `category`, `code`, `reason`, `suggestion`; available `path`, `patchConfigPath`, `modId`, `patchId`, `generatorId`, `operationIndex`, `operationLine`, `excerpt`, `lockBusy`, `lockOwner`, and `details` |
| `diagnostics`, `diagnosticCounts` | Grouped message-code dictionary (`E*`, `W*`, `I*`) and severity counts on every response |

| Exit status | Meaning               |
| ----------- | --------------------- |
| 0           | Success               |
| 1           | Execution failure     |
| 2           | Invalid CLI arguments |

Versions come from root Cargo.toml. Use status and exit status for automation. Human summary text can change; your script should survive a rewritten sentence.

Parse errors include the rejected `input` and a ranked `suggestions` array on
the error when matching candidates are available. `--json` and its unambiguous
prefixes also work for invalid input; stdout remains one JSON document and no
confirmation prompt is shown.

### Command result fields

| Commands | Fields |
| --- | --- |
| `build`, `validate`, `sync` | `outputs`, `changedFiles`, `warnings` (`W*`), `notices` (`I*`), `tests`, `skippedPatches`, `metrics`, `previewPath`, `previewPublished`, `applied`, `dryRun`, `recoveredInterruptedOperation` |
| `sync` (both live and `--dry-run`) | Also includes `restoreOriginals` and `removeAdditions` listing earlier-synced paths restored or removed |
| Each output in `outputs[]` | `targetRelativePath`, `state` (`present` or `absent`), `contentHash`, `bytes`, `fileHash`, `fileBytes`, `sourceType`, `contributors` |
| `list`, `explain` | `projects` (patches include `fileOperationCount`, `files`, `targets`, `generators`), `unmatchedFilters`, `warnings`, `notices`; `explain` adds `explanations` |
| `find` | `totalMatches`, `limit`, `truncated`, `searchedFiles`, `matches`, `warnings`, `notices` |
| `recover` | `files`, `restoreOriginals`, `removeAdditions`, `warnings`, `recoveredInterruptedOperation`, `dryRun` |
| `doctor` | `healthy`, installation/storage paths (`previewPath`, `previewExists`, roots, configs), `settings`, `operationLock`, `operationLockOwner`, `pendingTransaction`, `trackedFiles`, `trackedContributors`, `errors` |
| `init` | `projectPath`, `configPath`, `id`, `name`, `description`, `example`, `recoveredInterruptedOperation` |
| `cleanup` | `paths`, `protectedPaths`, `all`, `recoveredInterruptedOperation`, `dryRun` |
| `install-rust` | `toolchain`, `installed` |
| `release` | `releases[]` (`modId`, `version`, `prerelease`, `dist`, `archive`, nullable `deploy`, nullable `deploySkippedReason`), `warnings`, `dryRun` |
| `generators` | `generators[]` (`modId`, `directory`, `manifest`, nullable `template`, `managed`, `updated`, `rustVersion`), `dryRun` |
| `help`, `version` | `data.text`, `data.notices` (`I8`/`I9`), top-level `text`; `version` adds `data.version` |

`previewPublished` means the preview was saved locally.

Use `fileHash` (SHA-256) and `fileBytes` to verify a preview or synced file. Validation and dry runs report the same values for the files they would write. Use `contentHash` and `bytes` to compare the mod content before YMB adds ownership comments. For a removed file, both hashes are null and both sizes are zero.

Every result also includes a [message-code dictionary](message-codes.md) in
`diagnostics`, keyed by identifiers such as `W9`. Repeated messages share a
heading and retain every affected target. `diagnosticCounts` counts error,
warning and information occurrences. See the dictionary for the schema and
the distinction between a failed command and a warning in completed output.

Conflicting contributions stop the command and save comparison files. Fix the
selection or ordering and rerun; commands do not request conflict choices during work.

For release, `deploySkippedReason` explains a missing installer if neither portable YMB files nor Rust are available. `release --dry-run` only reports plans: no compilation, Rust installation, or `dist` replacement. Release rejects `--patch` and packages all feature code (including disabled and dev features) while excluding `tests/` folders.

## Option availability

| Option              | Available on                                                 | Use                                                           |
| ------------------- | ------------------------------------------------------------ | ------------------------------------------------------------- |
| `--mod <id>`        | `list`, `explain`, `find`, `validate`, `build`, `sync`, `recover`, `cleanup`, `release`, `generators` | Narrow the project selection |
| `--patch <id>`      | Project commands except `release` and `generators`           | Narrow selected features                                      |
| `--scope dev`       | `list`, `explain`, `find`, `validate`, `build`, `sync`, `cleanup` | Include development patches |
| `--verbose`         | All commands | Show the full human report. With `--json`, add progress on stderr. |
| `--no-cache`        | `validate`, `build`, `sync`                                  | Recompute cached work                                         |
| `--require-all`     | `validate`, `build`, `sync`                                  | Fail if an optional patch cannot apply                        |
| `--dry-run`         | `validate`, `build`, `sync`, `recover`, `cleanup`, `release`, `generators` | Review without replacing previews, release files, manifests, or game data |
| `--yes`             | `sync`, `recover`, `cleanup` | Skip confirmation. Required for writes from scripts. |
| `--install-rust`    | `validate`, `build`, `sync`, `release`, `install-rust` | Allow portable Rust setup if the command needs it. |
| `--prerelease`      | `release`                                                    | Mark packaged `Deploy-*.exe` installers as prerelease (tries `prereleaseUrl` first, falls back to stable `url`) |
| `--all`             | `cleanup`                                                    | Also clear unused recovery records after `recover`            |
| `--reset-changed`   | `sync`, `recover`                                            | Discard external edits to tracked files using saved originals |
| `--ymb-path <path>` | All commands                                                 | Choose a different YMB folder                                 |
| `--json`            | All commands                                                 | Return structured output for programs and agents              |

`init` accepts `--id`, `--name`, and `--description` instead of selection filters. A sole starter example is selected automatically. With several installed examples, choose one at the prompt or pass `--example NAME`; scripts must pass that option. With no examples installed, init fails without creating a project. `find` also has `--name`, `--type`, `--field`, `--file`, and `--limit`.

| Previous | You are here | Next |
| --- | --- | --- |
| [Generator SDK and execution](generators.md) | Reference · 5/7 · Commands and JSON output | [Errors, warnings, and message codes](message-codes.md) |
