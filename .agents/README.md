# YMB technical contracts

## NDF & templates (`ymb-core`)
- Parse NDF exclusively through the shared lexer/parser (`src/core/src/ndf/`). Ignore comments and strings in structural reads; exclude template declarations from object indexes while retaining nested objects.
- Collection entry spans exclude separators; deletions account for `separator_end`. Keep ownership markers on complete lines. Collection identity ignores comments and optional trailing commas.
- Compose bulk list actions in order; keep scalar overlap errors. Preserve exact decimal multiplication and rounding.
- Expand `forEach` before resolving bound variables. Preserve `$raw` vs `$string` and deterministic descriptor GUID reidentification.
- Enforce bounded resolution (256 MiB budget), bounded diffs (unchanged prefixes must not consume diff budget), and bounded caches.

## Generators & SDK (`ymb-sdk`)
- `ymb-sdk` is the sole mod-facing API; gameplay policy belongs in mod repos.
- Managed generators author only unique crate config in `ymb.cargo.toml`; YMB generates gitignored `Cargo.toml` in place before compiling (or via `YMB.exe generators`), inheriting mod metadata from `ymb.mod.yaml` and Rust/SDK/profile/lints/shared deps from root `Cargo.toml` / portable `sdk/Cargo.toml`. Read-only `validate`/`--dry-run` stage stale/missing manifests under `YMB/.ymb/mods/<id>/check/`.
- Generators must be deterministic and preserve project, patch, generator, region, GUID, and localisation identities.
- Sequential generators read the exact target they transform; cross-project writes require ordering and `allowWriteToModifiedFiles`. Preserve original merge bases and other contributors' generated regions.
- Persist identity registries via staged SDK owned-file writes; `validate`, `--dry-run`, and companion tests never commit them. Any failure preserves live game data, recovery records, and authored identities.
- Real `build` clears stale build work before running; `validate` and `--dry-run` preserve the existing preview.

## Security, files & recovery
- Reject path traversal, symlinks, junctions, Windows device names, case aliases, and file/directory collisions at boundaries.
- Capture immutable payloads once; pass file-backed descriptors for large transfers. Verify size, SHA-256, kind, token, and NDF syntax before publishing.
- Manifest and journal read/write size caps must agree. Validate all rollback snapshots before restoring any file. Never silently overwrite externally edited tracked files.

## Storage layout

| Content | Location & lifetime |
| --- | --- |
| Commented defaults | `ymb.config.yaml` (builder root) |
| Local installation overrides | `.ymb/config.yaml` |
| Portable binary, SDK, legal files | Builder root (outside `.ymb/`) |
| Compiler target, executables, result caches, staging | `YMB/.ymb/` (reused across runs; evicted LRU within caps) |
| Optional portable Rust | `YMB/.ymb/engine/` (retained across routine cleanup/updates) |
| Mod-level reusable binaries, receipts, licenses, identities | `<mod>/config/.ymb/` (no compiler trees or shipped caches) |
| Mod session temp & SDK caches | `YMB/.ymb/mods/<id>/` |
| Authored identities | `<mod>/config/` (outside disposable paths) |
| Release outputs | `<mod>/config/dist/`; `YMB/dist/` |

## Packaging invariants
- Default mod ZIPs include `config/` (excluding `tests/` and `<generator>/tests/`), `config/.ymb/`, and explicit `release.include` paths.
- Builder ZIP (`YMB-<ver>-windows-x64.zip`) excludes `resources/messages/`, `resources/release/`, `resources/README.md`, and local `.ymb/` state.
- Download URLs must point directly to HTTPS `.zip` archives. All Rust source trees use `src/`.
- Verify portable releases with Cargo/runtimes absent from `PATH`, Unicode paths, SHA-256 manifests, static DLL imports, preserved overrides, and `.ymb/` reset.
