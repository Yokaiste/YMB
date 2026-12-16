# CLI, JSON & Message Codes Reference

[All documentation](README.md)

## Commands

Run `YMB.exe` with no arguments in a terminal to open the [interactive menu](guide.md#interactive-menu), or run a command directly. Unique prefixes of commands and long flags work too (`.\YMB.exe val` runs `validate`).

| Command | Description |
| --- | --- |
| `build` | Build a preview in `.ymb/build/output/` without touching WARNO. |
| `sync` | Build, save the originals in `.ymb/backups/`, and apply the changes to the WARNO mod folder. [Base folders and ZIPs](configuration.md#game-file-lookup) are never changed. |
| `validate` | Check configs, rules, generators, and NDF syntax without writing files. |
| `restore` | Restore the saved originals and remove files YMB created. See [missing originals](guide.md#restoring-backups-and-missing-originals). |
| `list` | List projects, priorities, generators, and patches. |
| `explain` | Show why each patch is used (`USE`) or skipped (`SKIP`). |
| `find [QUERY]` | Search WARNO NDF objects. Filters: `--file <PATH>` (repeatable), `--name <TEXT>`, `--type <TEXT>`, `--field "Name=Value"`, `--limit <N>` (default `50`). |
| `doctor` | Check paths, locks, interrupted operations, the Rust toolchain, and tracked files. |
| `init [ID]` | Create a starter project. Without an ID, YMB asks for the ID, name, description, and example. With an ID, it uses the flags instead: `--name`, `--description`, `--example`, `--generator`. |
| `clean [--all]` | Delete previews, caches, and configured `tempPaths`. `--all` also removes unused backup data and per-mod session folders (`.ymb/sessions/`). |
| `generators` | Sync managed `Cargo.toml` files from `generator.toml`. |
| `fix [--only <STEPS>] [--skip <STEPS>]` | Format, lint, organize configs, remove useless defaults, organize Rust imports, and clean unused code in mod projects. Opens an interactive checklist (all enabled by default) unless `--only`, `--skip`, or `--yes` is passed. Steps: `configs`, `manifests`, `dead-code`, `rust-lint`, `rust-format`, `whitespace`. |
| `release` | Package `<Mod>-config.zip` and `Deploy-<Mod>.exe` (`--prerelease`, `--fetch-deps`). |
| `install-rust [--version <VER>]` | Install or check the portable Windows x64 Rust toolchain in `.ymb/rust/`. |

### Global flags

| Flag | Purpose |
| --- | --- |
| `-m` / `--mod <ID_OR_NAME>` | Only use these projects (repeatable) |
| `-p` / `--patch <ID_OR_NAME>` | Only use these patches: `patch_id` or `mod_id:patch_id` (repeatable) |
| `-s` / `--scope prod\|dev` | `prod` (default) uses normal patches; `dev` adds development patches |
| `-n` / `--dry-run` | Show what a command would do without writing files |
| `-v` / `--verbose` | Show full diagnostics, file lists, tracked files, and build timings |
| `-y` / `--yes` | Confirm `sync`, `restore`, and `clean` without a prompt |
| `-f` / `--force-overwrite` | Let `sync` / `restore` overwrite live files that were edited outside YMB |
| `--require-all` | Fail instead of skipping optional patches whose targets are missing |
| `--no-cache` | Ignore the patch and generator caches |
| `--install-rust` | Download portable Rust automatically if a generator needs it |
| `-r` / `--root <DIR>` | Use a different YMB folder |
| `-j` / `--json` | Print machine-readable JSON (schema v6) on stdout |

### Output

Reports go to stdout. Progress, prompts, and errors go to stderr. By default, reports stay short and show the summary (with elapsed time), warnings, and the next step; add `--verbose` for full file lists, diagnostic codes, and build timings. With `--json`, stdout contains a single JSON document and nothing else.

### Language

Set `YMB_LANG=<lang>` (default `en`) to pick a locale compiled from `locales/<lang>.toml`. Missing keys fall back to English.

## JSON contract (schema v6) & exit codes

```json
{
  "status": "ok",
  "exitCode": 0,
  "schemaVersion": 6,
  "ymbVersion": "3.1.0",
  "command": "build",
  "durationMs": 3670.4,
  "formats": { "config": 4, "plugin": 4, "cache": 3, "journal": 4, "backup": 2 },
  "data": { "summary": "Built preview with 98 files.", "outputs": [], "warnings": [], "notices": [] },
  "diagnostics": { "I1": { "severity": "info", "count": 1, "messages": [] } },
  "diagnosticCounts": { "error": 0, "warning": 0, "info": 1 }
}
```

`status` is `ok`, `error`, or `cancelled`. Failed commands add `error` and `errors`. Write commands set `data.recoveredInterruptedOperation: true` when YMB rolled back an interrupted operation before starting.

| Exit code | Meaning |
| --- | --- |
| `0` | Success, or cancelled by the user (`I2`) |
| `1` | Runtime, NDF, file, or generator error |
| `2` | Invalid command or configuration (`CommandError`, `ConfigError`) |
| `3` | Edit or file ownership conflict (`ConflictError`) |
| `4` | Restore stopped to protect your files (`RecoveryError`) |
| `5` | Rust toolchain missing or failed to install (`RustRequired`, `RustInstallError`) |

## Message codes

| Code | Meaning |
| --- | --- |
| `E1` | Invalid command or option, a `--mod`/`--patch` filter matched nothing, or another YMB command is running |
| `E2` / `E3` | Unknown or ambiguous menu command |
| `E4` | Invalid YAML, schema, variable, or dependency |
| `E7` | The WARNO mod folder is missing `GameData/` or `CommonData/` |
| `E8` / `E9` | Required target file not found / input file too large |
| `E10` | File system error (`IoError`) |
| `E11` / `E12` | Backup data is damaged / a tracked live file was changed outside YMB (see `--force-overwrite`) |
| `E13` | A folder moved while YMB was using it |
| `E14`, `E34`–`E36` | NDF syntax error, shown with a source excerpt |
| `E15` / `E16` / `E17` | Selector or `expect.referenced` error / path not found / selector matches several entries |
| `E18` / `E19` | A `strictNoChange` edit changed nothing / a strict removal target is already absent |
| `E21` | Two contributors edit the same lines (`Current` vs `Incoming`) |
| `E22` / `E23` / `E24` / `E25` | Generator failed / timed out / a generator test failed / generator data is invalid |
| `E26` | Backup metadata exceeds 64 MiB |
| `E28` | Template values exceed the 256 MiB memory budget |
| `E31` | `Deploy-<Mod>.exe` validation, download, or checksum error |
| `E37` | Other errors, including release packaging |
| `E38` / `E39` | A generator needs Rust (`install-rust`) / Rust installation failed |
| `W1` | A `--mod` or `--patch` filter matched nothing in `list` or `explain` |
| `W2` | Optional patch skipped because its target or selector is missing |
| `W3` | `.ymb/config.yaml` overrides a patch ID that doesn't exist (with `ignoreUnknownPatches: true`) |
| `W4` | An externally edited file was overwritten or restored (`--force-overwrite`) |
| `W5` | Restoring a shared file also undoes other projects' changes to it |
| `W7` | Generator warning |
| `W8` / `W9` / `W10` | An operation changed nothing / NDF removal target already absent / file removal target already absent |
| `I1` / `I2` / `I3` | Command summary / cancelled, nothing changed / terminal input closed |
| `I4` / `I5` | Expected no-op allowed by `allowNoChange` / generator notice |
| `I6` / `I7` | Interrupted operation rolled back / general notice |
| `I10` / `I11` | Files prepared for writing / removal (listed with `--verbose`) |

## `Deploy-<Mod>.exe` options

Every download is checked against a SHA-256 checksum (GitHub's asset digest or a `.sha256` file), and package contents must match their manifest. For offline installs, pass trusted local ZIPs with `--ymb-zip` and `--mod-zip`. Updates stop if a tracked game file was edited by hand; back up that edit first.

| Flag | Purpose |
| --- | --- |
| `-g` / `--game <FOLDER>` | WARNO mod folder to install into (default: the folder containing the `.exe`; must contain `GameData/`, `CommonData/`, and `GenerateMod.bat`). |
| `--ymb-zip <ZIP>` / `--mod-zip <ZIP>` | Use local archives instead of downloading from GitHub. |
| `-w` / `--with <NAME_OR_URL>` | Also install an optional dependency without asking (repeatable). |
| `-p` / `--prerelease` / `--allow-latest-ymb` | Use preview downloads / allow a newer YMB release than the mod's `ymbVersion` requires. |
| `-k` / `--keep-data` | Keep `.ymb/config.yaml` and each mod's saved data (`mods/<Mod>/config/.ymb/`). The portable Rust toolchain is always kept. |
| `-y` / `--yes` | Install without confirmation prompts. |
