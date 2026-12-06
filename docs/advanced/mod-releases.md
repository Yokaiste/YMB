# Package and share your mod

[All documentation](../README.md#advanced)

| Previous                                               | You are here                                | Next                          |
| ------------------------------------------------------ | ------------------------------------------- | ----------------------------- |
| [Recovery records and interrupted writes](recovery.md) | Advanced · 3/3 · Package and share your mod | [Documentation](../README.md) |

## Prepare locally

From the YMB folder, run:

```powershell
.\YMB.exe release --mod first_mod --json
```

Your files go in `mods/first_mod/config/dist/`. Share the ZIP, any `Deploy-first_mod.exe`, and the license files beside them.

Use `--dry-run` to check what will be packaged. Portable YMB builds `Deploy-<Mod>.exe` directly without Rust when no Rust generator needs compiling; if your mod has Rust generators to compile, add `--install-rust` or install Rust first.

Set your version in `config/ymb.mod.yaml`:

```yaml
release:
  version: "1.0.0"
```

The archive automatically includes `config/` and `config/.ymb/` while excluding `tests/` and `<generator>/tests/`. Use `release.include` for extras outside `config/` such as your `LICENSE` or `README.md`. See [release settings](../references/configuration.md#release-settings-and-download-dependencies) for all fields.

## Add an installer or dependencies

For an installer, add your archive's direct download URL. Replace the account and repository names below:

```yaml
release:
  version: "1.0.0"
  url: https://github.com/YOUR_NAME/YOUR_REPO/releases/latest/download/first_mod-config.zip
  prereleaseUrl: https://github.com/YOUR_NAME/YOUR_REPO/releases/download/preview/first_mod-config.zip
```

Leave `url` out if you only want a ZIP. Add optional `prereleaseUrl` alongside `url` (and on any entry under `dependencies`) if you publish prereleases from `dev` — prerelease builds try `prereleaseUrl` first and fall back to stable `url` if it fails. Other HTTPS file hosts work too.

Declare other mods under `dependencies`. Each needs a direct archive URL (and may add an optional `prereleaseUrl`). Required dependencies install automatically; optional ones ask first. Dependencies can have their own dependencies.

## Publish on GitHub

`init` includes a self-bootstrapping `.github/workflows/release.yml` that resolves the latest matching YMB release for your mod's `requires` range directly via the GitHub API (preferring matching beta/preview YMB releases on `beta`, `dev`, or prerelease versions, and matching stable YMB releases otherwise), checks out YMB's release scripts at that exact matched release commit, and builds and verifies your mod without hardcoding `@master`. Push your project folder (including `.github/`) to GitHub.

Push to `master` for `stable`, `beta` for `beta`, or `dev` for `preview`. Override any branch, tag, title, or description rule directly under `release:` in `config/ymb.mod.yaml`. Other branches run full validation without publishing. When publishing a prerelease (such as `dev` → `preview`), the workflow uses `dependencies[].prereleaseUrl` first and marks `Deploy-<Mod>.exe` with `--prerelease` so it tries `prereleaseUrl` first for both your mod and its dependencies — falling back to stable `url` whenever a prerelease archive is missing or fails. If a publishing branch also modifies `.github/workflows/` relative to your default branch (or if tag rulesets restrict `GITHUB_TOKEN`), add an optional `YMB_RELEASE_TOKEN` repository secret (Fine-Grained PAT with `Contents: write` and `Workflows: write`). If anything fails, open the failed Actions step to inspect the error.

By default, the title is the version. The description includes your mod's name and description, setup instructions, YMB links, and SHA-256 checksums. For example, to publish stable releases from `main` with a versioned tag:

```yaml
release:
  version: "1.0.0"
  title: "{{version}}"
  managedTags: '^v[0-9]+\.[0-9]+\.[0-9]+$'
  branches:
    - name: main
      tag: "v{{version}}"
      prerelease: false
      latest: true
```

## Install or update

Extract the project ZIP into `YMB/mods/`, or save its deploy EXE beside your WARNO mod's `GameData` and `CommonData` folders and run it. Run `GenerateMod.bat` after syncing, then enable the mod in WARNO.

The installer automatically picks the latest matching YMB release for the selected mods: stable releases prefer the newest matching stable YMB (falling back to a matching beta/preview if needed), while beta/preview installers (or runs with `--prerelease`) pick the newest matching YMB version including beta and preview builds. If no release matches, it offers the latest available YMB with a warning. Cancel unless you want to test an unsupported combination.

The installer checks the selected mods against your game files and saved originals. If the check fails, your installed mods stay in place. Once the check passes, the installer restores the tracked files, replaces YMB, and applies the new selection.

If the installer closes early, leave its files in place and run it again in the same WARNO mod folder.

> Updating restores all tracked files and replaces the whole YMB folder. Back up settings, identities, source edits, and other projects outside YMB first. Use `--preserve-user-data` to keep compatible settings and selected projects' persistent data; other projects and source edits are still removed.

| Previous                                               | You are here                                | Next                          |
| ------------------------------------------------------ | ------------------------------------------- | ----------------------------- |
| [Recovery records and interrupted writes](recovery.md) | Advanced · 3/3 · Package and share your mod | [Documentation](../README.md) |
