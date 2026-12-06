# YMB agent rules

## Scope & safety
- This repo is the YMB builder workspace. `mods/*` are separate mod repos; edit them only when included in the task.
- Never modify live WARNO game files (`GameData/`, `CommonData/`), `.ymb/state/`, or commit/tag/push unless explicitly requested.
- Preserve `LICENSE`, `NOTICE`, third-party notices, saved originals, rollback safety, and path/memory bounds.

## Engineering standards
- Read affected code, contracts, and [.agents/README.md](.agents/README.md) before editing.
- Root `Cargo.toml` is the single source of truth for version, MSRV, edition, format versions, release profile, lints, and shared workspace dependencies. Derive metadata from it; managed mod generators (`ymb.cargo.toml`) inherit mod metadata from `ymb.mod.yaml` and Rust/SDK/profile/lint/shared-dep config from YMB before compiling; keep `Cargo.lock` locked.
- Zero duplication and no legacy v1 shims: keep one shared implementation per behavior across callers. Prefer small, modular files and standard-library/existing helpers.
- Shared TUI in `src/ymb/src/ui/` owns rendering for `ymb`, `Deploy-*`, and `xtask` (`Dev.bat`): progress on stderr, `--json` silent on stderr unless verbose, plain ASCII when piped or `NO_COLOR`, input blocked only during unattended work.
- Declare real progress stages before work, advance at boundaries, stream transient details via `ui::phase`, omit skipped/dry-run stages, and mark/reset failures cleanly.
- `YMB.exe` and `Dev.bat` only write local files; remote uploads/releases belong exclusively to GitHub Actions workflows.
- Add focused behavior tests for new logic using synthetic temp fixtures (no live mod dependency).

## Copy, UX & docs
- User-facing copy (`README.md`, `resources/messages/en/*.json`, `docs/`): zero-knowledge clear, casual/slightly witty, concise, no filler, no internal jargon leaked. Errors must explain what failed (with source excerpts when applicable) and how to fix it.
- Showcase READMEs hook readers visually and link docs solely through `docs/README.md` (no navigation tables).
- `docs/learn/` is a zero-programming end-to-end course; keep Rust/coding guides in `docs/advanced/`, task guides in `docs/guides/`, contracts in `docs/references/`. Keep identical `Previous | You are here | Next` tables at top and bottom of every `docs/**/*.md` file and register every page in `docs/README.md`.
- AI agent files (`AGENTS.md`, `.agents/README.md`): ultra-compact, high-signal, zero filler, zero jokes, zero duplication.
- Community help link everywhere: `https://discord.gg/33Sqn6dTjf`.

## Verification
- Code changes: `cargo fmt --all --check`, `cargo clippy --workspace --all-features --all-targets --locked -- -D warnings`, `cargo test --workspace --all-features --locked`.
- Release/packaging changes: also run `cargo xtask release` and `cargo xtask verify-release`.
- Docs/message changes: run `.github/scripts/test-docs.ps1` and `.github/scripts/test-dev.ps1`.
