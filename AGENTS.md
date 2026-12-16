# YMB Agent Rules

## Scope & Safety
- This repo is the YMB builder workspace (`src/sdk`, `src/ymb`, `src/xtask`, `locales/`, `docs/`). `mods/*` are separate git repositories; edit them only when included in the task.
- Never modify live WARNO files (`GameData/`, `CommonData/`), `.ymb/backups/`, or commit/tag/push unless explicitly requested.
- Always preserve `LICENSE`, `NOTICE`, third-party notices, saved originals, rollback safety, and path/memory bounds.

## Architecture & Standards
- Root `Cargo.toml` is the single source of truth for version (`3.1.0`), edition (`2024`), MSRV (`1.100.1`), format versions (`config: 4`, `json: 6`, `plugin: 4`, `cache: 3`, `journal: 4`, `backup: 2`), release profile, workspace lints, and shared dependencies.
- `ymb-sdk` (`src/sdk`) is the single shared crate used by `ymb`, `xtask`, and mod Rust generators. User-facing strings live in `locales/en.toml` (compiled at build time by `src/sdk/build.rs` with runtime `YMB_LANG` fallback via `ymb_sdk::t!`).
- Managed mod generators (`generator.toml`) inherit metadata from `config/mod.yaml` and Rust/SDK/lint/profile/dep config from YMB.
- Workspace defaults live in `ymb.yaml` (local user overrides in `.ymb/config.yaml`). Patches support both flat `config/patch/*.patch.yaml` and nested `config/patch/**/patch.yaml`, plus native declarative `localisation:` blocks on mods and patches. All config keys (except `configVersion` and `id`) support dynamic `${...}` expressions with structured namespaces (`ymb`, `mod`, `patch`, `config`).
- `YMB.exe` and `Dev.bat` write only local files; remote GitHub Releases belong exclusively to `.github/workflows/{check,mod-release}.yml`.
- Keep changes lean, idiomatic, zero duplication, zero dead code, and backed by fast synthetic tests.

## Copy & Docs
- Keep user-facing docs (`README.md`, `docs/*.md`) concise, practical, and free of navigation-table boilerplate.
- YMB community help link (YMB code and docs): `https://discord.gg/33Sqn6dTjf`. Mods under `mods/*` may use their own Discord tracking links.

## Verification
- Code changes: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace --all-targets`.
- Maintenance shortcuts: `Dev.bat fix` formats, lints, sorts `Cargo.toml` dependencies, organizes `ymb.yaml` / welcome configs, and removes unused code; `Dev.bat update` updates the Rust toolchain, dependencies, and GitHub Actions.
- Release changes: `cargo xtask release` (builds, packages `dist/YMB.zip`, and runs portable Unicode no-Rust-in-PATH verification).
