# YMB mod authoring rules

## Scope & data
- Read the target mod's `AGENTS.md`, `config/ymb.mod.yaml`, and `LICENSE` before editing. Each folder under `mods/` is independent.
- Keep gameplay rules inside the mod; never edit YMB itself or another mod unless requested.
- Edit authored inputs under `mods/<id>/config/`, never previews (`.ymb/build/output/`) or live `GameData/`/`CommonData/`.
- Preserve existing project/patch/generator IDs, GUIDs, localisation tokens, generated-region owners, and identity registries.
- `sync`, `recover`, `release`, `GenerateMod.bat`, and destructive cleanup require explicit user authorization.
- Public mods built with YMB must credit [YMB](https://github.com/Yokaiste/YMB) with a working link; respect each project's `LICENSE`.

## Implementation & writing
- Make the smallest clean change: fix shared root causes, avoid duplication, reuse existing helpers/SDK before adding code, and keep gameplay policy with its feature.
- Use `version: 3` config format. Store mod persistent identities in `config/.ymb/` via SDK helpers and temporary data in `modSessionRoot` (`YMB/.ymb/mods/<id>/`). Put release extras in `release.include` with direct HTTPS `.zip` URLs. Keep Rust generator code under `src/` with a minimal `ymb.cargo.toml` (gitignore generated `Cargo.toml`; run `.\YMB.exe generators --mod <id>` or `build` to sync it).
- User-facing mod copy (`README.md`, `GUIDE.md`, `publish/workshop.txt`): clear for non-technical players, casual/slightly witty, visually rich, zero filler or internal jargon. Keep `AGENTS.md` compact with zero jokes or filler.

## Verification workflow
Run from the `YMB/` folder:
- `.\YMB.exe doctor --json` — installation and recovery health
- `.\YMB.exe list --mod <id> --json` / `explain --mod <id> --json` — active selection and patch reasons
- `.\YMB.exe find --json ...` — locate vanilla NDF objects/fields before writing selectors
- `.\YMB.exe build --mod <id> --require-all --json` — validate templates, NDF patches, generators, and tests into preview (safe; never writes live WARNO files)

Check exit code, JSON `status`, `diagnosticCounts.error`, AND `diagnosticCounts.warning` (a passing build can still emit ineffective-operation warnings). `--json` never prompts; pass `--yes` only for authorized writes.

## Reporting
- Start docs at [docs/README.md](docs/README.md). Report likely YMB bugs in [YSM Community Discord](https://discord.gg/33Sqn6dTjf) with version, command, minimal repro, and sanitized paths.
- End tasks with: behavior changed, checks run, unverified items (e.g., in-game check), and remaining risk.
