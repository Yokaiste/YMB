use std::io::Write;
use ymb::{commands, config::Context as BuilderContext, engine, plan::Selection};
use ymb_sdk::{
    Context, GeneratedFile, GeneratorEntry, Result, TestEntry, TestResult, ensure, paths,
    text::generated,
};

fn before_check(ctx: &mut Context) -> Result<Vec<TestResult>> {
    let src = ctx.read_target("GameData/Gameplay/Sample.ndf")?;
    ctx.notice("before check ran")?;
    if src.contains("Speed = 10") {
        Ok(vec![TestResult::passed("before_ok")])
    } else {
        Ok(vec![TestResult::failed(
            "before_ok",
            "Missing Speed = 10",
            "Check vanilla fixture",
        )])
    }
}

fn generate(ctx: &mut Context) -> Result<Vec<GeneratedFile>> {
    match ctx.variables.get("mode").and_then(|v| v.as_str()) {
        Some("sleep") => {
            std::thread::sleep(std::time::Duration::from_secs(5));
        }
        Some("bad_frame") => {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(&u32::MAX.to_le_bytes());
            let _ = out.flush();
            std::process::exit(0);
        }
        Some("crash") => {
            eprintln!("intentional fixture crash");
            std::process::exit(42);
        }
        _ => {}
    }
    ensure(
        ctx.read_optional_persistent_text("missing.txt")?.is_none(),
        "Expected an absent fixture file.",
        "Run this fixture in a clean project.",
    )?;
    ctx.write_persistent_text("empty.txt", "")?;
    ensure(
        ctx.read_optional_persistent_text("empty.txt")?.as_deref() == Some(""),
        "An empty fixture file was mistaken for a missing file.",
        "Check the persistent storage overlay.",
    )?;
    let target = "GameData/Gameplay/Sample.ndf";
    let src = ctx.read_target(target)?;
    let owner = ctx.generator_id().to_owned();
    let block = generated::render(
        &owner,
        &["Added is TUnit(Speed = 42)".into()],
        Some("Fixture"),
        None,
    )?;
    let next = generated::upsert(&src, &block, &owner)?;
    ctx.write_persistent_text("state.txt", "ok")?;
    ctx.notice("fixture generated")?;
    Ok(vec![ctx.output_generated(target, &next)?])
}

fn after_check(ctx: &mut Context) -> Result<Vec<TestResult>> {
    let src = ctx.read_target("GameData/Gameplay/Sample.ndf")?;
    if src.contains("Speed = 42") {
        Ok(vec![TestResult::passed("speed_updated")])
    } else {
        Ok(vec![TestResult::failed(
            "speed_updated",
            "Missing Speed = 42",
            "Check generator output",
        )])
    }
}

fn run_tests() {
    let tmp = tempfile::tempdir().unwrap();
    let game = tmp.path().join("WARNO");
    let root = game.join("YMB");
    std::fs::create_dir_all(game.join("GameData/Gameplay")).unwrap();
    std::fs::create_dir_all(game.join("CommonData")).unwrap();
    std::fs::create_dir_all(root.join("mods")).unwrap();
    paths::write_atomic(
        &game.join("GameData/Gameplay/Sample.ndf"),
        "UnitA is TUnit\n(\n    Speed = 10\n)\n",
    )
    .unwrap();
    paths::write_atomic(&root.join("ymb.config.yaml"), "version: 3\n").unwrap();

    let mut ctx = BuilderContext::resolve(Some(&root)).unwrap();
    ctx.config.settings.generator_timeout_seconds = 1;

    let self_exe = std::env::current_exe().unwrap();
    let mdir = ctx.mods.join("fix/config");
    let exe_name = format!("fixture_rpc_child{}", std::env::consts::EXE_SUFFIX);
    paths::copy_atomic(&self_exe, &mdir.join(&exe_name)).unwrap();

    let write_mod = |mode: &str| {
        paths::write_atomic(
            &mdir.join("ymb.mod.yaml"),
            format!(
                "version: 3\nid: fix\nname: Fix\nvariables:\n  mode: {mode}\ngenerators:\n  - id: sample\n    executable: {exe_name}\n    tests:\n      - {{ id: before_check, when: before }}\n      - {{ id: after_check, when: after }}\n"
            ),
        )
        .unwrap();
    };

    // 1. Happy path: before-test + generate + persistent writes + after-test, plus before-test cache hit.
    write_mod("ok");
    let plan = commands::prepare(ctx.clone(), Selection::default()).unwrap();
    let built = engine::materialize(&plan, 0).unwrap();
    let out = built
        .outputs
        .get(&paths::key("GameData/Gameplay/Sample.ndf"))
        .unwrap()
        .content
        .as_ref()
        .unwrap()
        .text()
        .unwrap();
    assert!(out.contains("Speed = 42"));
    assert_eq!(built.tests.len(), 2);
    assert!(
        built
            .notices
            .iter()
            .any(|n| n["reason"] == "before check ran")
    );
    assert!(
        built
            .notices
            .iter()
            .any(|n| n["reason"] == "fixture generated")
    );

    let cached_run = engine::materialize(&plan, 0).unwrap();
    assert_eq!(cached_run.tests.len(), 2);
    assert!(
        cached_run
            .notices
            .iter()
            .any(|n| n["reason"] == "before check ran")
    );

    // 2. Timeout -> E23
    write_mod("sleep");
    let plan = commands::prepare(ctx.clone(), Selection::default()).unwrap();
    let err = engine::materialize(&plan, 0).err().unwrap();
    assert_eq!(err.code.as_deref(), Some("E23"));

    // 3. Invalid protocol frame -> E25 (not masked as E23 timeout)
    write_mod("bad_frame");
    let plan = commands::prepare(ctx.clone(), Selection::default()).unwrap();
    let err = engine::materialize(&plan, 0).err().unwrap();
    assert_eq!(err.code.as_deref(), Some("E25"));

    // 4. Premature crash/EOF -> E22 with stderr detail (not masked as E23 timeout)
    write_mod("crash");
    let plan = commands::prepare(ctx, Selection::default()).unwrap();
    let err = engine::materialize(&plan, 0).err().unwrap();
    assert_eq!(err.code.as_deref(), Some("E22"));
    assert!(
        err.details
            .iter()
            .any(|d| d.contains("intentional fixture crash"))
    );
}

fn main() {
    let is_child = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .is_some_and(|stem| stem.starts_with("fixture_rpc_child"));
    if is_child {
        ymb_sdk::run(
            &[GeneratorEntry {
                name: "sample",
                generate,
            }],
            &[
                TestEntry {
                    name: "before_check",
                    run: before_check,
                },
                TestEntry {
                    name: "after_check",
                    run: after_check,
                },
            ],
        );
    } else {
        run_tests();
    }
}
