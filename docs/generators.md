# Rust Generators, SDK & Releases

[All documentation](README.md)

Use YAML for everyday tweaks and `bulk` rules. Reach for a Rust generator when you need logic across several files, procedural divisions or decks, binary parsing, or unit-tested code. Players don't need Rust: `YMB release` ships precompiled generator binaries inside the mod ZIP.

## Hands-on lesson: write and test a health generator

Finish the [Beginner Course](learn/00-warno-basics.md) first so `first_mod` and its welcome title are ready. We'll replace `first_mod`'s YAML health patch with a tested Rust generator that scales M1A1 and M1IP Abrams HP by `150%`, capped at `18`.

### 1. Register the generator in `health.patch.yaml`

Remove any `mods.first_mod` override from `.ymb/config.yaml`, then replace `mods/first_mod/config/patch/health.patch.yaml` with:

```yaml
configVersion: 4

id: gameplay.health
name: Capped tank health

generators:
  - id: health
    root: mod
    project: generator
    binary: scale-health
    entry: generate
    tests:
      - { id: health_checks, when: before }

variables:
  healthUnits:
    - Descriptor_Unit_M1A1_Abrams_US
    - Descriptor_Unit_M1IP_Abrams_US
  healthPercent: 150
  healthCap: 18
```

### 2. Create `mods/first_mod/config/generator/generator.toml`

```toml
[package]
name = "scale-health"

[dependencies]
serde_json.workspace = true
```

YMB writes `Cargo.toml` for you from `generator.toml`, your `mod.yaml`, and YMB's SDK path, edition, MSRV, and lints (`unsafe_code` is forbidden). Commit `generator.toml` and `Cargo.lock`, and keep the generated `Cargo.toml` out of Git.

The `ymb-sdk` dependency is added automatically. To use `assert_text_matches`, enable the optional `regex` feature:

```toml
[dependencies]
ymb-sdk = { workspace = true, features = ["regex"] }
```

### 3. Write `mods/first_mod/config/generator/src/main.rs`

```rust
#![forbid(unsafe_code)]

use serde_json::{Value, json};
use std::collections::HashMap;
use ymb_sdk::{
    Context, GeneratedFile, GeneratorEntry, Result, TestEntry, TestResult, ensure, ndf, values,
};

const FILE: &str = "GameData/Generated/Gameplay/TacticalUnits.ndf";
const HEALTH: &str = "ModulesDescriptors.[TBaseDamageModuleDescriptor].MaxPhysicalDamages";

fn operations(source: &str, names: &[String], percent: u64, cap: u64) -> Result<Vec<Value>> {
    ensure(!names.is_empty(), "healthUnits is empty.", "Add a unit name.")?;
    ensure(percent > 0 && cap > 0, "Health limits must be positive.", "Use positive whole numbers.")?;
    let blocks = ndf::scan(source)?;
    let index: HashMap<_, _> = blocks
        .iter()
        .filter_map(|b| b.name.map(|n| (n, b)))
        .collect();
    names
        .iter()
        .map(|name| {
            let block = index.get(name.as_str()).ok_or_else(|| {
                ymb_sdk::failure(format!("Missing unit {name}."), "Check TacticalUnits.ndf.")
            })?;
            let text = &source[block.span.clone()];
            let raw = &text[ndf::read::path_range(text, HEALTH)?];
            let scalar = ndf::values::parse_scalar(raw);
            let hp = scalar
                .value
                .as_f64()
                .filter(|hp| matches!(scalar.kind.as_str(), "int" | "float") && hp.is_finite() && *hp > 0.0)
                .ok_or_else(|| {
                    ymb_sdk::failure(format!("{name} has no positive numeric health."), "Check damage module.")
                })?;
            let health = (hp * percent as f64 / 100.0).round().clamp(1.0, cap as f64) as u64;
            Ok(json!({
                "op": "modify",
                "selector": { "kind": "field", "by": "path", "value": format!("{name}.{HEALTH}") },
                "value": health
            }))
        })
        .collect()
}

fn generate(ctx: &mut Context) -> Result<Vec<GeneratedFile>> {
    let names: Vec<String> = ctx.value("healthUnits")?;
    let percent = values::positive_integer(&ctx.variables["healthPercent"], "healthPercent")?;
    let cap = values::positive_integer(&ctx.variables["healthCap"], "healthCap")?;
    let source = ctx.read_target(FILE)?;
    let edits = operations(&source, &names, percent, cap)?;
    let output = ctx.patch(&source, FILE, &edits)?;
    Ok(vec![ctx.output_text(FILE, output.text)?])
}

fn check_rule() -> Result<()> {
    let source = [("Sample_A", 10), ("Sample_B", 14), ("Untouched", 8)]
        .map(|(name, hp)| {
            format!(
                "{name} is TEntityDescriptor\n(\n    ModulesDescriptors = [\n        TBaseDamageModuleDescriptor\n        (\n            MaxPhysicalDamages = {hp}\n        ),\n    ]\n)\n"
            )
        })
        .join("\n");
    let names = vec!["Sample_A".into(), "Sample_B".into()];
    let edits = operations(&source, &names, 150, 18)?;
    let expanded = ndf::ops::expand(&edits, &json!({}))?;
    let output = ndf::patch::apply(&source, &expanded, &ndf::ops::Identity::default())?;
    for (name, expected) in [("Sample_A", 15.0), ("Sample_B", 18.0), ("Untouched", 8.0)] {
        let raw = &output.text[ndf::read::path_range(&output.text, &format!("{name}.{HEALTH}"))?];
        ensure(
            ndf::values::parse_scalar(raw).value.as_f64() == Some(expected),
            format!("Wrong health for {name}."),
            "Check scaling and cap.",
        )?;
    }
    ensure(operations(&source, &["Missing".into()], 150, 18).is_err(), "Missing unit must fail.", "")?;
    ensure(operations(&source, &names, 0, 18).is_err(), "Zero percent must fail.", "")
}

fn health_checks(_: &mut Context) -> Result<Vec<TestResult>> {
    check_rule()?;
    Ok(vec![TestResult::passed("Health scaling, cap, untouched unit, and invalid inputs")])
}

fn main() {
    ymb_sdk::run(
        &[GeneratorEntry { name: "generate", generate }],
        &[TestEntry { name: "health_checks", run: health_checks }],
    );
}

#[test]
fn health_rule() {
    check_rule().unwrap();
}
```

### 4. Test & build it

```powershell
.\YMB.exe generators --mod first_mod          # write Cargo.toml
.\YMB.exe build --mod first_mod               # compile, run health_checks, and preview 15 HP
```

YMB compiles the generator with its portable Rust toolchain (`.ymb/rust/`, set up by `YMB.exe install-rust`) or with Rust from your PATH, then runs the `health_checks` test before generating. With Rust on your PATH, you can also run the `#[test]` unit tests directly: `cargo test` inside `mods\first_mod\config\generator`.

**Try it yourself:** Set `healthPercent: 200` in `health.patch.yaml`, run `build --mod first_mod`, and confirm both Abrams stop at `18` HP (instead of `20`). Restore `150` when finished.

---

## `ymb-sdk` API overview

| Area | Key helpers |
| --- | --- |
| **Context & variables** | `ctx.value`, `ctx.value_path`, `ctx.mod_folder`, `ctx.data_dir`, `ctx.session_dir`, `ctx.session_path` |
| **Targets & outputs** | `ctx.read_target`, `ctx.read_targets`, `ctx.read_base_targets`, `ctx.read_binary_target`, `ctx.output_text`, `ctx.output_binary`, `ctx.output_stream`, `ctx.output_generated`, `ctx.output_file` |
| **NDF** | `ndf::scan`, `ndf::validate`, `ndf::read::{direct_fields, path_range, path_segments, entries, select_block}`, `ndf::values::parse_scalar`, `ndf::patch::{apply, apply_bulk_edits, clone_block}`, `ctx.patch` |
| **Localisation** | `localisation::Dictionary::{parse, upsert, merge_csv, render, update_existing}` |
| **Generated regions** | `generated::{render, upsert, merge}` — own a delimited `// YMB GENERATED BLOCK START \| <owner>` / `END` block safely alongside other mods |
| **Data & cache** | `ctx.read_optional_data_text` distinguishes a missing file from an empty one; `ctx.read_data_text` returns empty text for both. Use `ctx.write_data_text` and `ctx.data_path` for durable data under `config/.ymb/`, and `ctx.cache_read` / `ctx.cache_write` for disposable results. |
| **Parallelism & assertions** | `parallel::map`, `ensure`, `assert_all`, `assert_text_includes`, `assert_text_matches` (needs the `regex` feature), `values::*` |

## Plugin protocol v4

Generators talk to `YMB.exe` over `stdin`/`stdout` using length-prefixed UTF-8 JSON frames (4 MiB limit). Each generator runs in a Windows Job Object with a memory limit. Message `type`s and call `method`s are camelCase:

1. The host sends `hello { protocol: 4, ymb, execution }`; the plugin replies `ready { protocol: 4, requires }`.
2. The host sends `run { entry, phase: "generate" | "test", testId, context }` (`context` carries `builder`, `selection`, `mod`, `patch`, `storage`, `generatorId`, `variables`, and cache settings).
3. The plugin sends `call` frames and the host answers each with a `reply`. Methods: `readTargets`, `readBaseTargets`, `readOwned`, `resolveOwned`, `createOutput`, `createOwned`, `commitOwned`, `cacheRead`, `cacheCreate`, `cacheCommit`, `notice`, `warning` (owned scopes: `owner`, `mod`, `data`).
4. The plugin finishes with `complete { outputs, tests }` or `failed { error }`.

## Packaging & GitHub Actions releases

1. Set `version`, `repository`, `release.url` (for example `"${mod.repository}/releases/download/${majorMinor(mod.version)}/MyMod-config.zip"`), and `release.include` in `config/mod.yaml`.
2. Build locally:
   ```powershell
   .\YMB.exe release --mod my_mod --fetch-deps
   ```
   This creates `config/dist/<Mod>-config.zip` (with precompiled generator binaries and `THIRD_PARTY_NOTICES.md`) and `Deploy-<Mod>.exe`.
3. Or call YMB's reusable workflow from `.github/workflows/release.yml` (publishes `x.x` releases automatically from `master` as stable, `dev` as preview, and `x.x`/`x.x.x` version branches):
   ```yaml
   jobs:
     release:
       permissions:
         contents: write
       uses: Yokaiste/YMB/.github/workflows/mod-release.yml@master
       with:
         mod-name: MyMod
   ```
