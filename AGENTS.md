# YMB Agent Rules

## Scope & Safety
- This repo is the YMB builder workspace (`src/sdk`, `src/ymb`, `src/xtask`, `locales/`, `docs/`). `mods/*` are separate git repositories; edit them only when included in the task.
- Never modify live WARNO files (`GameData/`, `CommonData/`), `.ymb/state/`, or commit/tag/push unless explicitly requested.
- Always preserve `LICENSE`, `NOTICE`, third-party notices, saved originals, rollback safety, and path/memory bounds.

## Architecture & Standards
- Root `Cargo.toml` is the single source of truth for version, edition (`2024`), MSRV (`1.100.1`), format versions, release profile, workspace lints, and shared dependencies.
- `ymb-sdk` (`src/sdk`) is the single shared crate used by `ymb`, `xtask`, and mod Rust generators. User-facing strings live in `locales/en.toml` (compiled at build time by `src/sdk/build.rs` with runtime `YMB_LANG` fallback via `ymb_sdk::t!`).
- Managed mod generators (`ymb.cargo.toml`) inherit metadata from `config/ymb.mod.yaml` and Rust/SDK/lint/profile/dep config from YMB.
- Patches support both flat `config/patch/*.patch.yaml` and nested `config/patch/**/ymb.patch.yaml`, plus native declarative `localisation:` blocks on mods and patches.
- `YMB.exe` and `Dev.bat` write only local files; remote GitHub Releases belong exclusively to `.github/workflows/{check,mod-release}.yml`.
- Keep changes lean, idiomatic, zero duplication, zero dead code, and backed by fast synthetic tests.

## Copy & Docs
- Keep user-facing docs (`README.md`, `docs/*.md`) concise, practical, and free of navigation-table boilerplate.
- YMB community help link (YMB code and docs): `https://discord.gg/33Sqn6dTjf`. Mods under `mods/*` may use their own Discord tracking links.

## Verification
- Code changes: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace --all-targets`.
- Release changes: `cargo xtask release` (builds, packages `dist/YMB*.zip`, and runs portable Unicode no-Rust-in-PATH verification).
