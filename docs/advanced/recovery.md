# Recovery records and interrupted writes

[All documentation](../README.md#advanced)

| Previous | You are here | Next |
| --- | --- | --- |
| [Layering, ownership, and large projects](composition.md) | Advanced · 2/3 · Recovery records and interrupted writes | [Package and share your mod](mod-releases.md) |

[What is saved](#what-is-saved) · [Interrupted operations](#interrupted-operations) · [Common failures](#common-failures)

For normal undo and updates, use [update and recovery](../guides/update-and-recover.md). Read this page when you need the storage and transaction rules.

## What is saved

| Record | Contents |
| --- | --- |
| .ymb/state/manifest.json | Owners, expected state, original hash, synced hash for each tracked file |
| .ymb/state/originals | Exact original bytes; a YMB-created file has an absent original |
| .ymb/transaction | Snapshots for rolling back an interrupted operation |

Manifests and journals have the same 64 MiB read/write limit. Oversized updates fail and roll back, keeping recovery data readable by the next command.

| Operation | File behavior |
| --- | --- |
| Sync | Write changed targets; update ownership even when bytes are equal |
| File leaves the selected build | Restore its original |
| Recover a contributor | Restore the whole matching file, including other contributors' changes |
| Recover a YMB-created file | Remove it |
| Repeat unchanged sync | No game-file writes |

External edits stop sync or recovery. Save them before --reset-changed. A file manually returned to its saved original is safe to sync again.

> [!WARNING]
> Keep saved originals. Missing, corrupt, or orphaned recovery data needs a trusted backup. Editing a manifest to dodge a checksum failure does not repair the bytes.

Doctor inspects recovery even with broken project YAML. Recovery can recreate missing `GameData/` and `CommonData/` from saved originals; build and sync require valid configs.

If a saved original has no matching manifest entry, `doctor` reports its path. Keep the file and restore the matching manifest from a trusted backup.

`cleanup --all` checks the recovery folder before deleting anything. Recover tracked files first. If you keep personal backups or notes in that folder, move them somewhere safe before running the command.

## Interrupted operations

The operation lock prevents concurrent writers. Its owner record includes host,
process id, token, command, and start time. Live or foreign-host locks are kept.
A later command can reclaim an abandoned local lock (including recycled PIDs where the OS native lock is no longer held). If the lock folder contains unrelated files, YMB leaves it in place and reports the path.

The transaction journal (format version `4`) snapshots each file before its first mutation: game files, authored generator writes, recovery records, and preview directory swaps. Snapshots have SHA-256 checksums and record expected write and deletion results.

Before a writing command starts new work:

```mermaid
flowchart TD
    A["Pending journal"] --> B["Validate every snapshot and current file"]
    B --> C{"Safe to restore all files?"}
    C -->|Yes| D["Roll back the interrupted writes"]
    D --> E["Start new work"]
    C -->|No| F["Stop and preserve recovery data"]
```

No file is restored until the whole set passes. Edits made after interruption stop rollback; --reset-changed cannot bypass that check.

| Command | Pending journal behavior |
| --- | --- |
| Command that writes output | Roll back before new work; clean committed journals |
| Validate, find, or a dry run | Wait for recovery before reading inputs that might include unfinished writes |
| Doctor, list, explain | Inspect the installation and leave the journal in place |

A journal whose roots no longer match configuration must be recovered using the original roots. Do not move the builder or change roots during an interrupted operation. A damaged rollback snapshot needs restoration from another backup — deleting the journal removes the rollback plan, not the problem.

## Common failures

| Failure | Action |
| --- | --- |
| Missing GameData or CommonData | Create a WARNO mod and point paths.gameRoot at it |
| Unsupported config version | Update that project's configuration to the supported format |
| Missing optional target | Check skipped patches; use --require-all before distribution |
| Conflict | Compare the saved conflict files, keep edits disjoint, or declare deliberate layering |
| Generator compile error | Fix the owning Cargo project, or register a compatible precompiled executable |
| Generator timeout | Fix unbounded work or adjust the measured deadline |
| Changed tracked target | Save external edits, then recover or sync with --reset-changed |
| Damaged backup or journal | Restore the named recovery data from a trusted backup |
| Game rejects valid NDF | Run WARNO's compiler and inspect its type/resource diagnostics |

Uncommentable and byte-exact assets use manifest tracking without in-file
markers. They have the same backup and checksum protections.


| Previous | You are here | Next |
| --- | --- | --- |
| [Layering, ownership, and large projects](composition.md) | Advanced · 2/3 · Recovery records and interrupted writes | [Package and share your mod](mod-releases.md) |
