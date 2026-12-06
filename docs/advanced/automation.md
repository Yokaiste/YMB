# Advanced: use YMB from scripts and AI tools

[All documentation](../README.md#advanced)

| Previous | You are here | Next |
| --- | --- | --- |
| [Advanced workflows](../README.md#advanced) | Advanced · Scripts and AI tools | [Commands and JSON reference](../references/commands.md) |

[The JSON contract](#the-json-contract)

This page is for people writing scripts or configuring AI tools. It assumes basic PowerShell and JSON knowledge. For everyday use, [build and apply through the CLI or menu](../guides/build-and-play.md).

Add --json for automation and AI agents. Stdout contains one JSON document, without human progress or prompts. Check both the exit status and status field. Exit status 0 means success, 1 an execution failure, and 2 invalid command arguments.

From PowerShell inside YMB:

~~~powershell
$result = & .\YMB.exe build --mod first_mod --json | ConvertFrom-Json
if ($LASTEXITCODE -ne 0 -or $result.status -ne 'ok' -or $result.diagnosticCounts.error -gt 0 -or $result.diagnosticCounts.warning -gt 0) {
    $result.diagnostics | ConvertTo-Json -Depth 20
    exit 1
}
$result.data.outputs | Select-Object targetRelativePath, sourceType
~~~

### The JSON contract

| Field | Meaning |
| --- | --- |
| `schemaVersion` | JSON contract version, currently `5` |
| `ymbVersion` | Application version derived from root Cargo.toml |
| `command`, `status`, `exitCode` | Requested command, `ok`/`error` outcome, and matching process exit code (`0`, `1`, or `2`) |
| `durationMs`, `selection` | Timing (on every response) and effective options for executed commands |
| `data` | Structured results on `ok` responses (including `text` on `help` and `version`, plus `version` on `version`) |
| `errors` | Structured execution or parse failures on `error` responses |
| `diagnostics`, `diagnosticCounts` | Grouped message-code dictionary (`E*`, `W*`, `I*`) and totals across all responses |
| `formats` | Configuration, plugin, cache, state, and journal versions |
| `sourceCompilerRequirement` | Compiler requirement for editing source |

Use ids, categories, codes, paths, and numbers for decisions. Reasons and suggestions are display text; their wording can change. Ignore unfamiliar additive fields. Help, version, and parse responses also retain top-level `text`.

Check `schemaVersion` before interpreting a saved result. See [commands and automation](../references/commands.md#json-contract) for each command's result fields.

NDF and config diagnostics use a stable `code`, 1-based `line` and `column`, and 0-based UTF-16 offset. Available `path`, `patchConfigPath`, `modId`, `modName`, `patchId`, `generatorId`, `operationIndex`, `operationLine`, `excerpt`, `lockBusy`, `lockOwner`, and `details` connect generated errors back to authored input or lock holders. Not every diagnostic carries every field.

`find` limits returned matches. Check `data.truncated` (or compare `data.totalMatches` with `data.matches.Count`) and narrow the query or raise `--limit`. `--verbose` does not lift the limit.

Pass --yes explicitly for unattended writes after authorizing the action. Launcher failures before the executable starts may return ordinary text; handle failed JSON parsing as a launch failure.

A command can finish with `status: ok` and still report warnings (`W8`/`W9` no-ops or skipped optional patches) in `diagnosticCounts.warning`. Check both `diagnosticCounts.error` and `diagnosticCounts.warning` (and never parse human prose or progress lines in scripts).

| Previous | You are here | Next |
| --- | --- | --- |
| [Advanced workflows](../README.md#advanced) | Advanced · Scripts and AI tools | [Commands and JSON reference](../references/commands.md) |
