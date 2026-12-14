mod dev;
mod verify;

use clap::{Parser, Subcommand};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
    time::{Duration, Instant},
};
use ymb::{
    compiler,
    config::Context,
    plugin, release,
    state::OperationLock,
    ui::{self, Progress, Ui},
};
use ymb_sdk::{Diagnostic, Result, metadata, paths};

#[derive(Parser)]
#[command(
    name = "xtask",
    about = "YMB workspace build, release, and verification tasks"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Interactive YMB developer menu (used by Dev.bat)
    #[command(disable_help_flag = true)]
    Dev {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Build release YMB.exe into dist/YMB.exe
    Build,
    /// Package dist/YMB.zip + dist/YMB.exe + checksums and verify the portable release
    Release {
        #[arg(long)]
        skip_verify: bool,
    },
    /// Verify staged dist/YMB.zip in an isolated Unicode folder with Rust stripped from PATH
    VerifyRelease,
    /// Remove dist/, target/, and disposable .ymb build/cache folders
    Clean,
    /// Benchmark a clean preview build with dist/YMB.exe
    Bench {
        #[arg(long = "mod")]
        mods: Vec<String>,
    },
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_owned()
}

fn main() -> ExitCode {
    ui::init_terminal();
    let cli = Cli::parse();
    let root = repo_root();
    let res = match cli.cmd {
        Cmd::Dev { args } => dev::run(&root, &args),
        Cmd::Build => build(&root),
        Cmd::Release { skip_verify } => package_release(&root, skip_verify),
        Cmd::VerifyRelease => verify::verify_release(&root),
        Cmd::Clean => clean(&root),
        Cmd::Bench { mods } => bench(&root, &mods),
    };
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) if err.code.as_deref() == Some("I2") => {
            eprint!("{}", Ui::stderr().error(&err, false));
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprint!("{}", Ui::stderr().error(&err, true));
            ExitCode::FAILURE
        }
    }
}

pub(crate) fn build(root: &Path) -> Result<()> {
    let _p = Progress::start(vec![
        "Build release YMB.exe".into(),
        "Verify static CRT imports & copy to dist/".into(),
    ]);
    let lock = paths::FileLock::try_acquire(&root.join(".ymb/dist.lock"), "xtask build")?;
    let tc = compiler::discover(root)?;
    let (exe, _) = release::build_builder(root, &tc)?;
    ui::step(1);
    if tc.host.contains("windows") {
        release::verify_static_imports(&exe, tc.host.ends_with("windows-gnullvm"))?;
    }
    let dst = root.join("dist").join(ymb::layout::EXECUTABLE);
    paths::copy_atomic(&exe, &dst)?;
    release::write_checksum(&dst)?;
    drop(lock);
    drop(_p);
    println!("Built {}", paths::display(&dst));
    Ok(())
}

pub(crate) fn package_release(root: &Path, skip_verify: bool) -> Result<()> {
    let mut steps = vec![
        "Build release YMB.exe".into(),
        "Stage portable layout, SDK, and notices".into(),
        "Create ZIP archives and SHA-256 checksums".into(),
    ];
    if !skip_verify {
        steps.push("Verify portable release in Unicode sandbox".into());
    }
    let progress = Progress::start(steps);
    let tc = compiler::discover(root)?;
    let (exe, packages) = release::build_builder(root, &tc)?;
    let zip_name = format!("YMB-{}.zip", metadata::VERSION);
    ui::step(1);
    // Verify staged artifacts INSIDE with_dist BEFORE atomically replacing root/dist/!
    release::with_dist(root, |dist| {
        let stage = dist.join("_stage");
        fs::create_dir_all(&stage).map_err(|e| Diagnostic::io(&stage, e))?;
        release::stage_builder(root, &stage, &exe, &packages, &tc)?;

        ui::step(2);
        let bin = dist.join(ymb::layout::EXECUTABLE);
        paths::copy_atomic(&stage.join(ymb::layout::EXECUTABLE), &bin)?;
        release::write_checksum(&bin)?;
        for notice in [
            "THIRD_PARTY_NOTICES.md",
            "licenses/rust-standard-library.html",
        ] {
            if stage.join(notice).is_file() {
                paths::copy_atomic(&stage.join(notice), &dist.join(notice))?;
            }
        }

        let zip = dist.join(&zip_name);
        release::zip_directory(&stage, &zip)?;
        release::write_checksum(&zip)?;

        let stable_zip = dist.join("YMB.zip");
        paths::copy_atomic(&zip, &stable_zip)?;
        release::write_checksum(&stable_zip)?;

        paths::remove_tree(dist, &stage)?;
        if !skip_verify {
            ui::step(3);
            verify::verify_release_in(dist)?;
        }
        Ok(())
    })?;
    drop(progress);
    println!(
        "Packaged release v{} into {}/dist/",
        metadata::VERSION,
        paths::display(root)
    );
    Ok(())
}

pub(crate) fn clean(root: &Path) -> Result<()> {
    let _p = Progress::start(vec!["Remove disposable build artifacts".into()]);
    let ctx = Context::resolve(Some(root))?;
    if ctx.journal.exists() {
        return Err(Diagnostic::new(
            "RecoveryError",
            "Pending interrupted YMB transaction exists.",
            "Run 'YMB doctor' or 'YMB recover' before cleaning.",
        )
        .at(&ctx.journal));
    }
    let _lock = OperationLock::acquire(&ctx, "xtask clean")?;
    let _dist_lock = paths::FileLock::try_acquire(&root.join(".ymb/dist.lock"), "xtask clean")?;
    let protected = [&ctx.game, &ctx.mods, &ctx.state];

    let mut targets: Vec<PathBuf> = [
        "dist",
        "target",
        ".ymb/build",
        ".ymb/cache",
        ".ymb/target",
        ".ymb/mods",
        ".ymb/dist.previous",
    ]
    .into_iter()
    .map(|rel| root.join(rel))
    .collect();

    if let Ok(entries) = fs::read_dir(root.join(".ymb")) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with("dist-stage-") {
                targets.push(entry.path());
            }
        }
    }

    for p in targets {
        if !p.exists() {
            continue;
        }
        if protected
            .iter()
            .any(|prot| paths::overlaps(&p, prot).unwrap_or(true))
        {
            continue;
        }
        if p.is_dir() {
            paths::remove_tree(root, &p)?;
        } else {
            let _ = fs::remove_file(&p);
        }
        println!("Removed {}", paths::display(&p));
    }
    Ok(())
}

pub(crate) fn bench(root: &Path, mods: &[String]) -> Result<()> {
    let exe = root.join("dist").join(ymb::layout::EXECUTABLE);
    if !exe.is_file() {
        build(root)?;
    }
    let _p = Progress::start(vec!["Run cold preview build benchmark".into()]);
    let mut cmd = Command::new(&exe);
    cmd.current_dir(root)
        .args(["build", "--no-cache", "--json"]);
    for m in mods {
        cmd.args(["--mod", m]);
    }
    let started = Instant::now();
    let out = plugin::capture(&mut cmd, Duration::from_secs(300))?;
    let elapsed = started.elapsed().as_secs_f64();
    if !out.status.success() {
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let detail = if !stdout.trim().is_empty() {
            stdout.trim().to_owned()
        } else {
            stderr.trim().to_owned()
        };
        return Err(Diagnostic::new(
            "CommandError",
            "Benchmark build failed.",
            "Inspect the build error details below.",
        )
        .detail(detail));
    }
    drop(_p);
    println!("Cold build finished in {elapsed:.2}s");
    Ok(())
}
