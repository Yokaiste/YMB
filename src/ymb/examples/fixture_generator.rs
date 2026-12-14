use ymb_sdk::{
    Context, GeneratedFile, GeneratorEntry, Result, TestEntry, TestResult, ensure, text::generated,
};

fn generate(ctx: &mut Context) -> Result<Vec<GeneratedFile>> {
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

fn check(ctx: &mut Context) -> Result<Vec<TestResult>> {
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

fn main() {
    ymb_sdk::run(
        &[GeneratorEntry {
            name: "sample",
            generate,
        }],
        &[TestEntry {
            name: "check",
            run: check,
        }],
    );
}
