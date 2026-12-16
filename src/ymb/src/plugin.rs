use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    io::{BufReader, BufWriter, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Output as CmdOutput, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ymb_sdk::{Diagnostic, Result, hash, metadata, paths, protocol::*, t, unique_id};

use crate::{
    compiler::{self, GeneratorProject, ModMetadata, SdkTarget},
    config::{Generator, GeneratorRoot, ModProject, check_requirement},
    engine::{self, Materialized, Output},
    layout,
    plan::Plan,
    storage,
};

// --- Windows Job Object Process Isolation & Capture ---

#[derive(Clone, Copy, Debug, Default)]
pub struct Usage {
    pub cpu_ms: u64,
    pub peak_memory_bytes: u64,
}

pub struct Process {
    pub child: Child,
    #[cfg(windows)]
    job: windows_sys::Win32::Foundation::HANDLE,
}

impl Process {
    pub fn spawn(cmd: &mut Command, memory_limit: Option<usize>) -> Result<Self> {
        let mut child = cmd.spawn().map_err(|e| {
            Diagnostic::new(
                "GeneratorError",
                format!("Failed to spawn process: {e}"),
                t!(sdk_protocol_hint),
            )
            .code("E22")
        })?;
        #[cfg(windows)]
        let job = unsafe {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Foundation::CloseHandle;
            use windows_sys::Win32::System::JobObjects::*;
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if !job.is_null() {
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                if let Some(limit) = memory_limit.filter(|&l| l > 0) {
                    info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_PROCESS_MEMORY;
                    info.ProcessMemoryLimit = limit;
                }
                let ok1 = SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    (&raw const info).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                let ok2 = AssignProcessToJobObject(job, child.as_raw_handle() as _);
                if ok1 == 0 || ok2 == 0 {
                    CloseHandle(job);
                    if memory_limit.is_some_and(|l| l > 0)
                        && child.try_wait().ok().flatten().is_none()
                    {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(Diagnostic::new(
                            "GeneratorError",
                            "Failed to apply Windows Job Object isolation and memory limits.",
                            t!(sdk_protocol_hint),
                        )
                        .code("E22"));
                    }
                    std::ptr::null_mut()
                } else {
                    job
                }
            } else {
                if memory_limit.is_some_and(|l| l > 0) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(Diagnostic::new(
                        "GeneratorError",
                        "Failed to create Windows Job Object for generator isolation.",
                        t!(sdk_protocol_hint),
                    )
                    .code("E22"));
                }
                std::ptr::null_mut()
            }
        };
        #[cfg(not(windows))]
        let _ = memory_limit;
        Ok(Self {
            child,
            #[cfg(windows)]
            job,
        })
    }

    pub fn usage(&self) -> Usage {
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::System::JobObjects::*;
            if !self.job.is_null() {
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                let mut acct: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = std::mem::zeroed();
                let mut out_len = 0u32;
                let peak = if QueryInformationJobObject(
                    self.job,
                    JobObjectExtendedLimitInformation,
                    (&raw mut info).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                    &raw mut out_len,
                ) != 0
                {
                    info.PeakProcessMemoryUsed as u64
                } else {
                    0
                };
                let cpu = if QueryInformationJobObject(
                    self.job,
                    JobObjectBasicAccountingInformation,
                    (&raw mut acct).cast(),
                    size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                    &raw mut out_len,
                ) != 0
                {
                    ((acct.TotalUserTime + acct.TotalKernelTime).max(0) as u64) / 10_000
                } else {
                    0
                };
                return Usage {
                    cpu_ms: cpu,
                    peak_memory_bytes: peak,
                };
            }
        }
        Usage::default()
    }

    pub fn terminate(&mut self) {
        #[cfg(windows)]
        unsafe {
            if !self.job.is_null() {
                windows_sys::Win32::System::JobObjects::TerminateJobObject(self.job, 1);
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            if !self.job.is_null() {
                windows_sys::Win32::Foundation::CloseHandle(self.job);
            }
        }
    }
}

const MAX_CAPTURE_BYTES: u64 = 64 << 20;

fn read_capped(mut pipe: impl Read) -> Vec<u8> {
    let mut buf = Vec::new();
    let _ = pipe.by_ref().take(MAX_CAPTURE_BYTES).read_to_end(&mut buf);
    let _ = std::io::copy(&mut pipe, &mut std::io::sink());
    buf
}

pub fn capture(cmd: &mut Command, timeout: Duration) -> Result<CmdOutput> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut proc = Process::spawn(cmd, None)?;
    let stdout_pipe = proc.child.stdout.take().unwrap();
    let stderr_pipe = proc.child.stderr.take().unwrap();
    let t_out = thread::spawn(move || read_capped(stdout_pipe));
    let t_err = thread::spawn(move || read_capped(stderr_pipe));
    let deadline = Instant::now() + timeout;
    let status = loop {
        match proc.child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    proc.terminate();
                    drop(proc);
                    let _ = t_out.join();
                    let _ = t_err.join();
                    return Err(Diagnostic::new(
                        "GeneratorError",
                        "Subprocess exceeded its time limit.",
                        "Increase timeout or inspect the slow process.",
                    )
                    .code("E23"));
                }
                thread::sleep(Duration::from_millis(15));
            }
            Err(e) => {
                proc.terminate();
                drop(proc);
                let _ = t_out.join();
                let _ = t_err.join();
                return Err(Diagnostic::io(Path::new("subprocess"), e));
            }
        }
    };
    // Closing the Windows job also closes inherited pipes in lingering children.
    drop(proc);
    Ok(CmdOutput {
        status,
        stdout: t_out.join().unwrap_or_default(),
        stderr: t_err.join().unwrap_or_default(),
    })
}

// --- Compilation & Preparation ---

#[derive(Clone, Debug)]
pub struct Prepared {
    pub path: PathBuf,
    pub hash: String,
    pub manifest: Option<PathBuf>,
    pub packages: HashSet<String>,
}

struct GeneratorSpec {
    mod_idx: usize,
    code_root: PathBuf,
    spec: GeneratorProject,
    binary: Option<String>,
    dest: PathBuf,
    meta: ModMetadata,
}

fn collect_specs(plan: &Plan) -> Result<Vec<GeneratorSpec>> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for &mod_idx in &plan.mods {
        let proj = &plan.projects[mod_idx];
        let mut gens: Vec<(&Path, &Generator)> = proj
            .config
            .generators
            .iter()
            .filter(|g| g.enabled)
            .map(|g| (proj.config_root.as_path(), g))
            .collect();
        for &pr in &plan.patches {
            if pr.project == mod_idx {
                let p = &proj.patches[pr.patch];
                for g in &p.config.generators {
                    if g.enabled {
                        gens.push((p.root.as_path(), g));
                    }
                }
            }
        }
        for (owner_root, g) in gens {
            let Some(project_ref) = &g.project else {
                continue;
            };
            let code_root = match g.root {
                GeneratorRoot::Owner => owner_root.to_owned(),
                GeneratorRoot::Mod => proj.config_root.clone(),
            };
            let spec = compiler::resolve_project(&code_root, project_ref)?;
            let dest = if let Some(exe) = &g.executable {
                paths::resolve(&code_root, exe)?
            } else {
                storage::generator_bin(&proj.config_root, &spec.manifest, g.binary.as_deref())?
            };
            let key = generator_key(&code_root, &spec.manifest, g.binary.as_deref());
            if seen.insert(key) {
                out.push(GeneratorSpec {
                    mod_idx,
                    code_root,
                    spec,
                    binary: g.binary.clone(),
                    dest,
                    meta: proj.generator_metadata(),
                });
            }
        }
    }
    Ok(out)
}

// Keep generated Cargo.toml and Cargo.lock writes inside the session on
// validation. Clean up even when toolchain discovery or compilation fails.
fn with_manifest<T>(
    builder: &Path,
    item: &GeneratorSpec,
    check_only: bool,
    compile: impl FnOnce(&Path, bool) -> Result<T>,
) -> Result<T> {
    let project = &item.spec;
    if !check_only {
        compiler::sync_manifest(builder, project, &item.meta, SdkTarget::Live, false)?;
        return compile(&project.manifest, false);
    }
    let locked = project.dir.join("Cargo.lock").is_file();
    if !project.is_managed() && locked {
        return compile(&project.manifest, true);
    }
    if project.is_managed()
        && locked
        && !compiler::sync_manifest(builder, project, &item.meta, SdkTarget::Live, true)?
    {
        return compile(&project.manifest, true);
    }
    let parent = item.dest.parent().unwrap();
    let stage = parent.join(format!("src-{}", unique_id()));
    let result = (|| {
        paths::copy_tree_filtered_volatile(&project.dir, &stage, &["target", ".git"])?;
        let manifest_name = project
            .manifest
            .file_name()
            .unwrap_or_else(|| std::ffi::OsStr::new("Cargo.toml"));
        let staged = GeneratorProject {
            manifest: stage.join(manifest_name),
            dir: stage.clone(),
            template: project.template.clone(),
        };
        if staged.is_managed() {
            compiler::sync_manifest(builder, &staged, &item.meta, SdkTarget::Live, false)?;
        }
        compile(&staged.manifest, false)
    })();
    if stage.exists() {
        let _ = paths::remove_tree(parent, &stage);
    }
    result
}

pub fn prepare(plan: &mut Plan, auto_install_rust: bool) -> Result<()> {
    let specs = collect_specs(plan)?;
    for mut item in specs {
        let owner = &plan.projects[item.mod_idx];
        let key = generator_key(&item.code_root, &item.spec.manifest, item.binary.as_deref());
        let check = |dest: &Path| {
            compiler::check_up_to_date(
                &plan.context.root,
                &item.spec,
                Some(&item.meta),
                item.binary.as_deref(),
                dest,
            )
        };
        // Portable installs ship a verified prebuilt executable. Validation must
        // be able to use it before falling back to the writable session cache.
        let mut status = check(&item.dest)?;
        if matches!(status, compiler::UpToDate::Stale { .. }) && plan.check_only {
            let bin = storage::generator_bin(
                &owner.config_root,
                &item.spec.manifest,
                item.binary.as_deref(),
            )?;
            item.dest = storage::session_dir(&plan.context.root, &owner.config.id)?
                .join("check")
                .join(bin.file_name().unwrap());
            status = check(&item.dest)?;
        }
        if let compiler::UpToDate::Fresh { hash: h } = status {
            plan.generators.insert(
                key,
                Prepared {
                    path: item.dest,
                    hash: h,
                    manifest: Some(item.spec.manifest),
                    packages: HashSet::new(),
                },
            );
            continue;
        }
        let had_lock = item.spec.dir.join("Cargo.lock").is_file();
        let cached_fp = match status {
            compiler::UpToDate::Stale { fingerprint } if had_lock => fingerprint,
            _ => None,
        };
        let (built_exe, packages) = with_manifest(
            &plan.context.root,
            &item,
            plan.check_only,
            |compile_manifest, locked| {
                let msrv = compiler::project_msrv(compile_manifest)?;
                let tc = match &plan.compiler {
                    Some(c)
                        if semver::Version::parse(&c.version)
                            .ok()
                            .zip(semver::Version::parse(&msrv).ok())
                            .is_some_and(|(have, need)| have >= need) =>
                    {
                        c.clone()
                    }
                    _ => {
                        let c = compiler::ensure(&plan.context, &msrv, auto_install_rust)?;
                        plan.compiler = Some(c.clone());
                        c
                    }
                };
                if plan.selection.progress() {
                    crate::ui::phase(format!("Compiling Rust generator for {}", owner.config.id));
                }
                compile_project(
                    &plan.context.root,
                    &tc,
                    compile_manifest,
                    item.binary.as_deref(),
                    locked,
                )
            },
        )?;
        paths::copy_atomic(&built_exe, &item.dest)?;
        let h = if cached_fp.is_some() && plan.check_only {
            compiler::stamp_executable_with(cached_fp, item.binary.as_deref(), &item.dest)?
        } else {
            compiler::stamp_executable(
                &plan.context.root,
                &item.spec,
                Some(&item.meta),
                item.binary.as_deref(),
                &item.dest,
            )?
        };
        plan.generators.insert(
            key,
            Prepared {
                path: item.dest,
                hash: h,
                manifest: Some(item.spec.manifest),
                packages,
            },
        );
    }
    Ok(())
}

pub fn compile_project(
    builder_root: &Path,
    tc: &compiler::Toolchain,
    manifest: &Path,
    binary: Option<&str>,
    locked: bool,
) -> Result<(PathBuf, HashSet<String>)> {
    let target_dir = compiler::cargo_target_dir(builder_root);
    let manifest_arg = compiler::plain_path(manifest);
    let mut cmd = tc.command(&tc.cargo);
    cmd.args(["build", "--release", "--manifest-path"])
        .arg(&manifest_arg)
        .args(["--target-dir"])
        .arg(&target_dir);
    if locked {
        cmd.arg("--locked");
    }
    if let Some(bin) = binary {
        cmd.args(["--bin", bin]);
    }
    compiler::run_cargo_build(
        tc,
        &mut cmd,
        compiler::CargoBuildContext {
            expected_bin: binary,
            category: "GeneratorError",
            fail_reason: format!(
                "Failed to compile Rust generator at {}.",
                paths::display(manifest)
            ),
            fail_hint: "Fix the Rust compilation error shown above.",
            missing_reason: "Cargo produced no executable for generator.",
            error_path: Some(manifest),
            error_code: Some("E22"),
        },
    )
}

pub fn sync_all_manifests(
    builder_root: &Path,
    projects: &[ModProject],
    dry_run: bool,
) -> Result<Vec<Value>> {
    let mut report = Vec::new();
    let mut seen = HashSet::new();
    for proj in projects {
        let meta = proj.generator_metadata();
        for (code_root, g) in proj.generators() {
            let Some(pref) = &g.project else {
                continue;
            };
            let spec = compiler::resolve_project(code_root, pref)?;
            if !seen.insert(paths::key(spec.manifest.to_string_lossy())) {
                continue;
            }
            let updated = if spec.is_managed() {
                compiler::sync_manifest(builder_root, &spec, &meta, SdkTarget::Live, dry_run)?
            } else {
                false
            };
            report.push(json!({
                "modId": proj.config.id,
                "manifest": paths::display(&spec.manifest),
                "managed": spec.is_managed(),
                "updated": updated
            }));
        }
    }
    Ok(report)
}

fn generator_key(code_root: &Path, manifest: &Path, binary: Option<&str>) -> String {
    format!(
        "{}::{}::{}",
        paths::key(code_root.to_string_lossy()),
        paths::key(manifest.to_string_lossy()),
        binary.unwrap_or("")
    )
}

// --- RPC Execution Loop ---

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    BeforeTest,
    Generate,
    AfterTest,
}

impl Phase {
    fn wire(self) -> RunPhase {
        match self {
            Self::Generate => RunPhase::Generate,
            Self::BeforeTest | Self::AfterTest => RunPhase::Test,
        }
    }
}

enum Destination {
    Output(String),
    Owned(PathBuf),
    Cache(String, String),
}

struct Created {
    path: PathBuf,
    kind: ContentKind,
    dest: Destination,
}

fn create_staged(
    staging: &Path,
    created: &mut HashMap<String, Created>,
    kind: ContentKind,
    dest: Destination,
) -> Result<HostReply> {
    if created.len() >= MAX_OUTPUTS * 4 {
        return Err(protocol_error(t!(cli_plugin_stage_limit)));
    }
    let token = unique_id();
    let path = staging.join(&token);
    created.insert(
        token.clone(),
        Created {
            path: path.clone(),
            kind,
            dest,
        },
    );
    Ok(HostReply::Path { token, path })
}

fn take_staged(
    staging: &Path,
    created: &mut HashMap<String, Created>,
    payload: &Payload,
) -> Result<Created> {
    let rec = created
        .remove(&payload.token)
        .ok_or_else(|| protocol_error(t!(sdk_payload_changed)))?;
    if rec.path != payload.path || rec.kind != payload.kind {
        return Err(protocol_error(t!(sdk_payload_changed)));
    }
    paths::assert_no_links(staging, &rec.path)?;
    Ok(rec)
}

fn validate_outputs(owner: &ModProject, outputs: &mut [GeneratedFile]) -> Result<()> {
    let mut registered = HashSet::new();
    if outputs
        .iter()
        .any(|out| !out.generated_block_owners.is_empty())
    {
        let id = &owner.config.id;
        for generator in &owner.config.generators {
            registered.insert(format!("{id}::{}", generator.id));
        }
        for patch in &owner.patches {
            for generator in &patch.config.generators {
                registered.insert(format!("{id}:{}:{}", patch.config.id, generator.id));
            }
        }
    }
    let mut targets = HashSet::with_capacity(outputs.len());
    for out in outputs {
        if !out.generated_block_owners.is_empty()
            && (out.payload.kind != ContentKind::Text
                || out
                    .generated_block_owners
                    .iter()
                    .any(|name| !registered.contains(name)))
        {
            return Err(protocol_error(t!(cli_plugin_owners)));
        }
        out.target_relative_path = paths::game_relative(&out.target_relative_path)?;
        if !targets.insert(paths::key(&out.target_relative_path)) {
            return Err(protocol_error(t!(
                cli_plugin_duplicate,
                target = out.target_relative_path
            )));
        }
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct CachedTests {
    tests: Vec<TestResult>,
    notices: Vec<Value>,
    targets: BTreeMap<String, (String, Option<String>)>,
    base_targets: BTreeMap<String, (String, Option<String>)>,
    owned: BTreeMap<PathBuf, Option<String>>,
}

// Companion tests may read their own writes. Only successful generation can
// publish those writes (and their preconditions) to the rest of the build.
fn with_owned_scope<'a>(
    built: &mut Materialized<'a>,
    phase: Phase,
    run: impl FnOnce(&mut Materialized<'a>) -> Result<()>,
) -> Result<()> {
    let owned = built.owned.clone();
    let originals = built.owned_originals.clone();
    let outcome = run(built);
    if phase != Phase::Generate || outcome.is_err() {
        built.owned = owned;
        built.owned_originals = originals;
    }
    outcome
}

pub fn execute(
    built: &mut Materialized<'_>,
    project: usize,
    patch: Option<usize>,
    gen_cfg: &Generator,
    variables: &Value,
    phase: Phase,
    test_id: Option<&str>,
) -> Result<()> {
    let owner = &built.plan.projects[project];
    let patch_cfg = patch.map(|i| &owner.patches[i]);
    let owner_root = patch_cfg.map_or(&owner.config_root, |p| &p.root);
    let code_root = match gen_cfg.root {
        GeneratorRoot::Owner => owner_root,
        GeneratorRoot::Mod => &owner.config_root,
    };
    let compiled = resolve_prepared(built, code_root, gen_cfg)?;
    let identity = format!(
        "{}:{}:{}",
        owner.config.id,
        patch_cfg.map_or("", |p| p.config.id.as_str()),
        gen_cfg.id
    );
    let session_root = storage::session_dir(&built.plan.context.root, &owner.config.id)?;
    let cache = built
        .generator_caches
        .entry(project)
        .or_insert_with(|| {
            std::sync::Arc::new(engine::Cache::at(
                &built.plan.context,
                session_root.join("cache"),
                built.plan.selection.use_cache,
            ))
        })
        .clone();
    let cache_salt = hash(format!(
        "{}:{}:{identity}",
        metadata::BUILD_ID,
        compiled.hash
    ));
    let test_key = hash(
        serde_json::to_vec(&(
            cache_salt.as_str(),
            gen_cfg.entry(),
            test_id,
            variables,
            &built.plan.selection,
            built.plan.context.builder_info(),
            &built.plan.context.config.paths,
            &built.plan.context.config.settings,
            owner_root,
            (
                &owner.config_path,
                &owner.config.name,
                &owner.config.description,
            ),
            patch_cfg.map(|p| (&p.config_path, &p.config.name, &p.config.description)),
        ))
        .unwrap(),
    );

    with_owned_scope(built, phase, |built| {
        if phase == Phase::BeforeTest
            && let Some(snap) = cache.read(&built.store, "before-tests", &test_key)?
            && let Ok(cached) = serde_json::from_slice::<CachedTests>(&snap.read()?)
            && before_cache_valid(built, project, &cached)?
        {
            built.tests.extend(cached.tests);
            built.notices.extend(cached.notices);
            return Ok(());
        }

        let staging = built
            .plan
            .context
            .work
            .join(format!("stage-{}", unique_id()));
        fs::create_dir_all(&staging).map_err(|e| Diagnostic::io(&staging, e))?;
        let mut session = RpcSession::new(
            built,
            project,
            patch,
            gen_cfg,
            &compiled.path,
            variables,
            phase,
            test_id,
            &identity,
            &session_root,
            &cache,
            &cache_salt,
            &test_key,
            &staging,
        )?;
        let outcome = session.run();
        let _ = paths::remove_tree(&built.plan.context.work, &staging);
        outcome
    })
}

fn resolve_prepared(
    built: &Materialized<'_>,
    code_root: &Path,
    gen_cfg: &Generator,
) -> Result<Prepared> {
    if let Some(pref) = &gen_cfg.project {
        let spec = compiler::resolve_project(code_root, pref)?;
        let key = generator_key(code_root, &spec.manifest, gen_cfg.binary.as_deref());
        if let Some(p) = built.plan.generators.get(&key) {
            return Ok(p.clone());
        }
    }
    if let Some(exe) = &gen_cfg.executable {
        let p = paths::resolve(code_root, exe)?;
        if !p.is_file() {
            return Err(Diagnostic::new(
                "GeneratorError",
                "Generator executable not found.",
                t!(common_fix_config),
            )
            .at(&p)
            .code("E22"));
        }
        return Ok(Prepared {
            hash: paths::hash_file(&p)?,
            path: p,
            manifest: None,
            packages: HashSet::new(),
        });
    }
    Err(Diagnostic::new(
        "GeneratorError",
        "Generator binary was not prepared.",
        t!(common_fix_config),
    )
    .code("E22"))
}

fn before_cache_valid(
    built: &mut Materialized<'_>,
    project: usize,
    cached: &CachedTests,
) -> Result<bool> {
    if cached.tests.is_empty()
        || cached.tests.len() > MAX_OUTPUTS
        || cached
            .tests
            .iter()
            .any(|tr| tr.status != TestStatus::Passed)
        || built.notices.len().saturating_add(cached.notices.len()) > MAX_OUTPUTS
    {
        return Ok(false);
    }
    for (path, expected) in cached.targets.values() {
        let cur = built.visible(path, project)?.map(|s| s.hash);
        if &cur != expected {
            return Ok(false);
        }
    }
    for (path, expected) in cached.base_targets.values() {
        let cur = built.base_target(path, project)?.map(|s| s.hash);
        if &cur != expected {
            return Ok(false);
        }
    }
    for (path, expected) in &cached.owned {
        if paths::assert_no_links(&built.plan.projects[project].config_root, path).is_err() {
            return Ok(false);
        }
        let cur = built.owned_read(path)?.map(|s| s.hash);
        if &cur != expected {
            return Ok(false);
        }
    }
    Ok(true)
}

enum FrameEvent {
    Msg(PluginMessage),
    Err(Box<Diagnostic>),
    Eof,
}

fn read_frame_event(reader: &mut impl Read) -> FrameEvent {
    let mut header = [0u8; 4];
    let mut read = 0usize;
    while read < 4 {
        match reader.read(&mut header[read..]) {
            Ok(0) if read == 0 => return FrameEvent::Eof,
            Ok(0) => {
                return FrameEvent::Err(protocol_error("Unexpected EOF in protocol frame header."));
            }
            Ok(n) => read += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return FrameEvent::Err(protocol_error(e.to_string())),
        }
    }
    let length = u32::from_le_bytes(header) as usize;
    if length == 0 || length > MAX_FRAME_BYTES {
        return FrameEvent::Err(protocol_error(t!(sdk_frame_length)));
    }
    let mut bytes = vec![0u8; length];
    if let Err(e) = reader.read_exact(&mut bytes) {
        return FrameEvent::Err(protocol_error(e.to_string()));
    }
    match serde_json::from_slice(&bytes) {
        Ok(msg) => FrameEvent::Msg(msg),
        Err(e) => FrameEvent::Err(protocol_error(e.to_string())),
    }
}

struct RpcSession<'a, 'b> {
    built: &'a mut Materialized<'b>,
    project: usize,
    patch: Option<usize>,
    gen_cfg: &'a Generator,
    exe: &'a Path,
    variables: &'a Value,
    phase: Phase,
    test_id: Option<&'a str>,
    identity: &'a str,
    session_root: &'a Path,
    cache: &'a engine::Cache,
    cache_salt: &'a str,
    test_key: &'a str,
    staging: &'a Path,
    owner_root: PathBuf,
    mod_root: PathBuf,
    data_dir: PathBuf,
    mod_id: String,
    patch_id: Option<String>,
    created: HashMap<String, Created>,
    targets_read: BTreeMap<String, (String, Option<String>)>,
    base_read: BTreeMap<String, (String, Option<String>)>,
    owned_read: BTreeMap<PathBuf, Option<String>>,
    cacheable: bool,
}

impl<'a, 'b> RpcSession<'a, 'b> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        built: &'a mut Materialized<'b>,
        project: usize,
        patch: Option<usize>,
        gen_cfg: &'a Generator,
        exe: &'a Path,
        variables: &'a Value,
        phase: Phase,
        test_id: Option<&'a str>,
        identity: &'a str,
        session_root: &'a Path,
        cache: &'a engine::Cache,
        cache_salt: &'a str,
        test_key: &'a str,
        staging: &'a Path,
    ) -> Result<Self> {
        let owner = &built.plan.projects[project];
        let patch_cfg = patch.map(|i| &owner.patches[i]);
        let owner_root = patch_cfg.map_or(&owner.config_root, |p| &p.root).to_owned();
        let mod_root = owner.config_root.clone();
        let data_dir = storage::data_dir(&owner.config_root)?;
        let mod_id = owner.config.id.clone();
        let patch_id = patch_cfg.map(|p| p.config.id.clone());
        Ok(Self {
            built,
            project,
            patch,
            gen_cfg,
            exe,
            variables,
            phase,
            test_id,
            identity,
            session_root,
            cache,
            cache_salt,
            test_key,
            staging,
            owner_root,
            mod_root,
            data_dir,
            mod_id,
            patch_id,
            created: HashMap::new(),
            targets_read: BTreeMap::new(),
            base_read: BTreeMap::new(),
            owned_read: BTreeMap::new(),
            cacheable: true,
        })
    }

    fn run(&mut self) -> Result<()> {
        let mut cmd = Command::new(self.exe);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .current_dir(&self.owner_root);
        let limit = self
            .built
            .plan
            .context
            .config
            .settings
            .memory_budget_mib
            .saturating_mul(1 << 20);
        let mut proc = Process::spawn(&mut cmd, Some(limit))?;
        let mut stdin = BufWriter::new(proc.child.stdin.take().unwrap());
        let stdout = BufReader::new(proc.child.stdout.take().unwrap());
        let mut stderr = proc.child.stderr.take().unwrap();
        let err_thread = thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stderr.by_ref().take(1 << 20).read_to_end(&mut bytes);
            let _ = std::io::copy(&mut stderr, &mut std::io::sink());
            String::from_utf8_lossy(&bytes).into_owned()
        });

        let (tx, rx) = mpsc::sync_channel(1);
        let reader_thread = thread::spawn(move || {
            let mut reader = stdout;
            loop {
                let ev = read_frame_event(&mut reader);
                let stop = !matches!(ev, FrameEvent::Msg(_));
                if tx.send(ev).is_err() || stop {
                    break;
                }
            }
        });

        let timeout = Duration::from_secs(
            self.built
                .plan
                .context
                .config
                .settings
                .generator
                .timeout_seconds,
        );
        let started = Instant::now();
        let recv = || -> Result<PluginMessage> {
            let rem = timeout.saturating_sub(started.elapsed());
            let timeout_error = || {
                Diagnostic::new(
                    "GeneratorError",
                    "Generator exceeded its time limit.",
                    t!(sdk_protocol_hint),
                )
                .code("E23")
            };
            if rem.is_zero() {
                return Err(timeout_error());
            }
            match rx.recv_timeout(rem) {
                Ok(FrameEvent::Msg(msg)) => Ok(msg),
                Ok(FrameEvent::Err(err)) => Err(err),
                Ok(FrameEvent::Eof) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    Err(Diagnostic::new(
                        "GeneratorError",
                        "Generator closed unexpectedly before completing.",
                        t!(sdk_panic_hint),
                    )
                    .code("E22"))
                }
                Err(mpsc::RecvTimeoutError::Timeout) => Err(timeout_error()),
            }
        };

        let notice_start = self.built.notices.len();
        let finish = self.protocol_loop(&mut stdin, recv);

        drop(stdin);
        if finish.is_err() {
            proc.terminate();
        }
        // Bound post-Complete exit wait so a hanging plugin cannot block YMB indefinitely.
        let exit_deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            match proc.child.try_wait() {
                Ok(Some(st)) => break Ok(st),
                Ok(None) if Instant::now() < exit_deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Ok(None) => {
                    proc.terminate();
                    break proc.child.wait();
                }
                Err(e) => break Err(e),
            }
        };
        let usage = proc.usage();
        drop(rx);
        drop(proc);
        let _ = reader_thread.join();
        let stderr_text = err_thread.join().unwrap_or_default();
        self.built.metrics.generator_cpu_ms += usage.cpu_ms;
        self.built.metrics.peak_generator_memory_bytes = self
            .built
            .metrics
            .peak_generator_memory_bytes
            .max(usage.peak_memory_bytes);

        let (mut outputs, tests) = finish.map_err(|mut err| {
            if !stderr_text.trim().is_empty() && err.details.is_empty() {
                err = err.detail(stderr_text.trim());
            }
            err
        })?;
        if !status.is_ok_and(|s| s.success()) {
            return Err(Diagnostic::new(
                "GeneratorError",
                "Generator exited with non-zero status.",
                t!(sdk_panic_hint),
            )
            .detail(stderr_text)
            .code("E22"));
        }

        if outputs.len() > MAX_OUTPUTS || tests.len() > MAX_OUTPUTS {
            return Err(protocol_error(t!(sdk_too_many_outputs)));
        }
        if (self.phase == Phase::Generate && !tests.is_empty())
            || (self.phase != Phase::Generate && !outputs.is_empty())
        {
            return Err(protocol_error(t!(cli_plugin_test_result)));
        }
        if self.phase == Phase::Generate {
            let owner = &self.built.plan.projects[self.project];
            let patch_cfg = self.patch.map(|i| &owner.patches[i]);
            validate_outputs(owner, &mut outputs)?;
            let contrib = engine::contributor(owner, patch_cfg, Some(&self.gen_cfg.id));
            for out in outputs {
                let rel = out.target_relative_path;
                let rec = take_staged(self.staging, &mut self.created, &out.payload)?;
                if !matches!(&rec.dest, Destination::Output(target) if *target == rel) {
                    return Err(protocol_error(t!(sdk_payload_changed)));
                }
                let snap =
                    self.built
                        .store
                        .import_staged(&rec.path, rec.kind, Some(&out.payload.hash))?;
                if snap.bytes != out.payload.bytes {
                    return Err(protocol_error(t!(sdk_payload_changed)));
                }
                let key = paths::key(&rel);
                let observed = self
                    .targets_read
                    .get(&key)
                    .or_else(|| self.base_read.get(&key))
                    .map(|(_, h)| match h.as_deref() {
                        Some(h) => engine::Observed::Present(h),
                        None => engine::Observed::Absent,
                    })
                    .unwrap_or(engine::Observed::Unobserved);
                self.built.combine(
                    Output {
                        target: rel,
                        content: Some(snap),
                        contributors: vec![contrib.clone()],
                        source_type: "generator".into(),
                        preserve: false,
                    },
                    self.project,
                    observed,
                    &out.generated_block_owners,
                )?;
            }
        } else {
            for tr in &tests {
                if tr.status == TestStatus::Failed {
                    let mut diag = Diagnostic::new(
                        "TestFailure",
                        tr.reason
                            .clone()
                            .unwrap_or_else(|| format!("Companion test '{}' failed.", tr.name)),
                        tr.suggestion
                            .clone()
                            .unwrap_or_else(|| "Fix the failing generator check.".into()),
                    )
                    .code("E24");
                    if !tr.details.is_empty() {
                        diag = diag.detail(tr.details.join("\n"));
                    }
                    return Err(diag);
                }
            }
            if self.phase == Phase::BeforeTest && self.cacheable && !tests.is_empty() {
                let cached = CachedTests {
                    tests: tests.clone(),
                    notices: self.built.notices[notice_start..].to_vec(),
                    targets: std::mem::take(&mut self.targets_read),
                    base_targets: std::mem::take(&mut self.base_read),
                    owned: std::mem::take(&mut self.owned_read),
                };
                let _ = self.cache.write(
                    &self.built.store,
                    "before-tests",
                    self.test_key,
                    serde_json::to_vec(&cached).unwrap(),
                );
            }
            self.built.tests.extend(tests);
        }
        Ok(())
    }

    fn protocol_loop(
        &mut self,
        stdin: &mut BufWriter<std::process::ChildStdin>,
        recv: impl Fn() -> Result<PluginMessage>,
    ) -> Result<(Vec<ymb_sdk::protocol::GeneratedFile>, Vec<TestResult>)> {
        let execution_id = unique_id();
        write_frame(
            stdin,
            &HostMessage::Hello {
                protocol: metadata::PLUGIN_VERSION,
                ymb: metadata::VERSION.into(),
                execution: execution_id,
            },
        )?;
        match recv()? {
            PluginMessage::Ready { protocol, requires } => {
                check_protocol(protocol)?;
                if !requires.trim().is_empty() {
                    check_requirement(&requires, self.exe, None)?;
                }
            }
            PluginMessage::Failed { error } => return Err(error),
            _ => return Err(protocol_error("Unexpected handshake message.")),
        }

        let owner = &self.built.plan.projects[self.project];
        let patch_cfg = self.patch.map(|i| &owner.patches[i]);
        let context_info = ContextInfo {
            builder: self.built.plan.context.builder_info(),
            selection: serde_json::to_value(&self.built.plan.selection).unwrap(),
            r#mod: OwnerInfo {
                id: owner.config.id.clone(),
                name: owner.config.name.clone(),
                version: owner.config.version.clone(),
                description: owner.config.description.clone(),
                root_dir: owner.config_root.clone(),
                config_path: owner.config_path.clone(),
            },
            patch: patch_cfg.map(|p| OwnerInfo {
                id: p.config.id.clone(),
                name: p.config.name.clone(),
                version: String::new(),
                description: p.config.description.clone(),
                root_dir: p.root.clone(),
                config_path: p.config_path.clone(),
            }),
            storage: StorageInfo {
                data_dir: self.data_dir.clone(),
                session_dir: self.session_root.to_owned(),
            },
            generator_id: self.identity.to_owned(),
            variables: self.variables.clone(),
            cache_enabled: self.built.plan.selection.use_cache,
            cache_max_bytes: self.cache.entry_limit(),
            cache_salt: self.cache_salt.into(),
        };
        write_frame(
            stdin,
            &HostMessage::Run {
                entry: self.gen_cfg.entry().into(),
                phase: self.phase.wire(),
                test_id: self.test_id.map(str::to_owned),
                context: Box::new(context_info),
            },
        )?;

        let mut last_id = 0;
        loop {
            match recv()? {
                PluginMessage::Call { id, call } => {
                    if id <= last_id {
                        return Err(protocol_error(t!(cli_plugin_id)));
                    }
                    last_id = id;
                    let reply = match self.handle_call(call) {
                        Ok(reply) => reply,
                        Err(error) => HostReply::Error { error },
                    };
                    write_frame(stdin, &HostMessage::Reply { id, reply })?;
                }
                PluginMessage::Complete { outputs, tests } => return Ok((outputs, tests)),
                PluginMessage::Failed { error } => return Err(error),
                _ => return Err(protocol_error("Unexpected plugin message.")),
            }
        }
    }

    fn handle_call(&mut self, call: HostCall) -> Result<HostReply> {
        let is_base = matches!(call, HostCall::ReadBaseTargets { .. });
        let is_warn = matches!(call, HostCall::Warning { .. });
        Ok(match call {
            HostCall::Notice { reason } | HostCall::Warning { reason } => {
                if reason.trim().is_empty()
                    || reason.len() > 4096
                    || self.built.notices.len() >= MAX_OUTPUTS
                {
                    return Err(protocol_error(t!(cli_plugin_notice)));
                }
                let mut entry = json!({
                    "code": if is_warn { "W7" } else { "I5" },
                    "modId": self.mod_id,
                    "generatorId": self.gen_cfg.id,
                    "reason": reason,
                });
                if let Some(pid) = &self.patch_id {
                    entry["patchId"] = json!(pid);
                }
                self.built.notices.push(entry);
                HostReply::Changed { changed: false }
            }
            HostCall::ReadTargets { paths: reqs, kind }
            | HostCall::ReadBaseTargets { paths: reqs, kind } => {
                if reqs.len() > MAX_OUTPUTS {
                    return Err(protocol_error(t!(cli_plugin_read_limit)));
                }
                let mut files = Vec::with_capacity(reqs.len());
                for req in reqs {
                    let rel = paths::game_relative(&req)?;
                    let snap = if is_base {
                        self.built.base_target(&rel, self.project)?
                    } else {
                        self.built.visible(&rel, self.project)?
                    };
                    let rec = (rel.clone(), snap.as_ref().map(|s| s.hash.clone()));
                    if is_base {
                        self.base_read.insert(paths::key(&rel), rec);
                    } else {
                        self.targets_read.insert(paths::key(&rel), rec);
                    }
                    let mut payload = snap.ok_or_else(|| engine::missing(&rel))?.payload();
                    payload.kind = kind;
                    files.push((req, payload));
                }
                HostReply::Payloads { files }
            }
            HostCall::ReadOwned { path, scope } => {
                let p = owned_path(
                    &self.owner_root,
                    &self.mod_root,
                    &self.data_dir,
                    &path,
                    scope,
                )?;
                let snap = self.built.owned_read(&p)?;
                self.owned_read
                    .entry(p)
                    .or_insert_with(|| snap.as_ref().map(|s| s.hash.clone()));
                HostReply::OptionalPayload {
                    payload: snap.map(|s| s.payload()),
                }
            }
            HostCall::ResolveOwned { path, scope } => {
                let p = owned_path(
                    &self.owner_root,
                    &self.mod_root,
                    &self.data_dir,
                    &path,
                    scope,
                )?;
                match self.built.owned_read(&p) {
                    Ok(snap) => {
                        self.owned_read
                            .entry(p.clone())
                            .or_insert_with(|| snap.map(|s| s.hash));
                    }
                    Err(_) => self.cacheable = false,
                }
                HostReply::Path {
                    token: String::new(),
                    path: p,
                }
            }
            HostCall::CreateOutput { target, kind } => {
                let target = paths::game_relative(&target)?;
                create_staged(
                    self.staging,
                    &mut self.created,
                    kind,
                    Destination::Output(target),
                )?
            }
            HostCall::CreateOwned { path, scope } => {
                let p = owned_path(
                    &self.owner_root,
                    &self.mod_root,
                    &self.data_dir,
                    &path,
                    scope,
                )?;
                create_staged(
                    self.staging,
                    &mut self.created,
                    ContentKind::Text,
                    owned_destination(p)?,
                )?
            }
            HostCall::CommitOwned { payload } => {
                let rec = take_staged(self.staging, &mut self.created, &payload)?;
                let Destination::Owned(dst) = rec.dest else {
                    return Err(protocol_error("Token is not an owned file."));
                };
                let snap =
                    self.built
                        .store
                        .import_staged(&rec.path, rec.kind, Some(&payload.hash))?;
                if snap.bytes != payload.bytes {
                    return Err(protocol_error(t!(sdk_payload_changed)));
                }
                // The changed flag depends on the pre-write contents. Do not reuse
                // a test result whose reads may have observed its own overlay.
                self.cacheable = false;
                let changed = self.built.owned_write(dst, snap)?;
                HostReply::Changed { changed }
            }
            HostCall::CacheRead { namespace, key } => {
                paths::identifier(&namespace)?;
                paths::identifier(&key)?;
                self.cacheable = false;
                let ns = format!("{}:{namespace}", self.identity);
                let snap = self.cache.read(&self.built.store, &ns, &key)?;
                HostReply::OptionalPayload {
                    payload: snap.map(|s| s.payload()),
                }
            }
            HostCall::CacheCreate { namespace, key } => {
                paths::identifier(&namespace)?;
                paths::identifier(&key)?;
                let ns = format!("{}:{namespace}", self.identity);
                create_staged(
                    self.staging,
                    &mut self.created,
                    ContentKind::Binary,
                    Destination::Cache(ns, key),
                )?
            }
            HostCall::CacheCommit { payload } => {
                let rec = take_staged(self.staging, &mut self.created, &payload)?;
                let Destination::Cache(ns, key) = rec.dest else {
                    return Err(protocol_error("Token is not a cache entry."));
                };
                let bytes = paths::read_limited(&rec.path, self.cache.entry_limit())?;
                if bytes.len() as u64 != payload.bytes || hash(&bytes) != payload.hash {
                    return Err(protocol_error("Cache payload checksum mismatch."));
                }
                let changed = self.cache.write(&self.built.store, &ns, &key, bytes)?;
                HostReply::Changed { changed }
            }
        })
    }
}

fn owned_path(
    owner_root: &Path,
    mod_root: &Path,
    data_dir: &Path,
    rel: &str,
    scope: OwnedScope,
) -> Result<PathBuf> {
    let base = match scope {
        OwnedScope::Owner => owner_root,
        OwnedScope::Mod => mod_root,
        OwnedScope::Data => data_dir,
    };
    paths::resolve(base, rel)
}

fn owned_destination(path: PathBuf) -> Result<Destination> {
    if path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| {
            name.eq_ignore_ascii_case(layout::MOD_CONFIG)
                || name.eq_ignore_ascii_case(layout::PATCH_CONFIG)
                || name.to_ascii_lowercase().ends_with(".patch.yaml")
        })
    {
        return Err(protocol_error(t!(common_owned_config)));
    }
    Ok(Destination::Owned(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::Context, plan::Selection};

    #[test]
    fn only_successful_generation_publishes_owned_writes() -> Result<()> {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("YMB");
        fs::create_dir(&root).unwrap();
        let plan = Plan::new(Context::resolve(Some(&root))?, Selection::default(), vec![])?;
        let mut built = Materialized::new(&plan)?;
        let existing = plan.context.mods.join("example/config/value.txt");
        let scratch = existing.with_file_name("scratch.txt");
        paths::write_atomic(&existing, "on disk")?;
        with_owned_scope(&mut built, Phase::Generate, |built| {
            built.owned_write(
                existing.clone(),
                built.store.put("generated", ContentKind::Text)?,
            )?;
            Ok(())
        })?;
        let originals = built.owned_originals.clone();
        for phase in [Phase::BeforeTest, Phase::AfterTest, Phase::Generate] {
            let result = with_owned_scope(&mut built, phase, |built| {
                let dirty = built.store.put("temporary", ContentKind::Text)?;
                built.owned_write(existing.clone(), dirty.clone())?;
                built.owned_write(scratch.clone(), dirty)?;
                assert_eq!(built.owned_read(&existing)?.unwrap().text()?, "temporary");
                assert_eq!(built.owned_read(&scratch)?.unwrap().text()?, "temporary");
                if phase == Phase::Generate {
                    return Err(protocol_error("intentional failure"));
                }
                Ok(())
            });
            assert_eq!(result.is_err(), phase == Phase::Generate);
            assert_eq!(built.owned_originals, originals);
            assert_eq!(built.owned_read(&existing)?.unwrap().text()?, "generated");
            assert!(built.overlay(&scratch).is_none());
        }
        assert_eq!(fs::read_to_string(&existing).unwrap(), "on disk");
        assert!(!scratch.exists());
        Ok(())
    }

    #[test]
    fn owned_outputs_protect_normalized_mod_and_patch_configuration() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let owner = root.join("patch/example");
        let data = root.join(".ymb");
        for scope in [OwnedScope::Owner, OwnedScope::Mod, OwnedScope::Data] {
            for rel in [
                "folder/../MOD.yaml",
                "nested/patch.YAML",
                r"patch\flat.PaTcH.yaml",
            ] {
                let path = owned_path(&owner, root, &data, rel, scope).unwrap();
                assert!(owned_destination(path).is_err());
            }
            let path = owned_path(&owner, root, &data, "test.yaml", scope).unwrap();
            assert!(owned_destination(path).is_ok());
        }
    }

    #[test]
    fn generated_regions_require_registered_owners_and_unique_targets() {
        let project = ModProject {
            config: serde_json::from_value(json!({
                "configVersion": 4, "id": "demo", "name": "Demo", "generators": [{"id": "one"}]
            }))
            .unwrap(),
            config_root: PathBuf::new(),
            config_path: PathBuf::new(),
            root: PathBuf::new(),
            patches: vec![crate::config::Patch {
                config: serde_json::from_value(json!({
                    "configVersion": 4, "id": "nested", "name": "Nested", "scope": "prod",
                    "generators": [{"id": "two"}]
                }))
                .unwrap(),
                root: PathBuf::new(),
                config_path: PathBuf::new(),
            }],
        };
        let mut out = GeneratedFile {
            target_relative_path: "GameData/demo.ndf".into(),
            payload: Payload {
                token: "token".into(),
                path: PathBuf::new(),
                kind: ContentKind::Text,
                hash: hash([]),
                bytes: 0,
            },
            generated_block_owners: vec!["demo::one".into(), "demo:nested:two".into()],
        };
        assert!(validate_outputs(&project, std::slice::from_mut(&mut out)).is_ok());
        let mut duplicate = out.clone();
        duplicate.target_relative_path = "GameData/sub/../DEMO.ndf".into();
        assert!(validate_outputs(&project, &mut [out.clone(), duplicate]).is_err());
        out.payload.kind = ContentKind::Binary;
        assert!(validate_outputs(&project, std::slice::from_mut(&mut out)).is_err());
        out.payload.kind = ContentKind::Text;
        out.generated_block_owners.push("different::one".into());
        assert!(validate_outputs(&project, &mut [out]).is_err());
    }

    #[test]
    fn staging_tokens_bind_payload_path_and_kind_and_are_single_use() -> Result<()> {
        let tmp = tempfile::tempdir().unwrap();
        let mut created = HashMap::new();
        for (wrong_path, kind) in [
            (true, ContentKind::Text),
            (false, ContentKind::Binary),
            (false, ContentKind::Text),
        ] {
            let HostReply::Path { token, path } = create_staged(
                tmp.path(),
                &mut created,
                ContentKind::Text,
                Destination::Owned(tmp.path().join("result.txt")),
            )?
            else {
                unreachable!()
            };
            let payload = Payload {
                token,
                path: if wrong_path {
                    tmp.path().join("other")
                } else {
                    path
                },
                kind,
                bytes: 0,
                hash: hash([]),
            };
            assert_eq!(
                take_staged(tmp.path(), &mut created, &payload).is_ok(),
                !wrong_path && kind == ContentKind::Text
            );
            assert!(take_staged(tmp.path(), &mut created, &payload).is_err());
        }
        Ok(())
    }

    #[test]
    fn frame_reader_distinguishes_eof_from_protocol_errors() {
        let mut empty: &[u8] = &[];
        assert!(matches!(read_frame_event(&mut empty), FrameEvent::Eof));

        let bad_len = u32::MAX.to_le_bytes();
        assert!(matches!(
            read_frame_event(&mut bad_len.as_slice()),
            FrameEvent::Err(e) if e.code.as_deref() == Some("E25")
        ));

        let mut bad_json = Vec::new();
        bad_json.extend_from_slice(&2u32.to_le_bytes());
        bad_json.extend_from_slice(b"{{");
        assert!(matches!(
            read_frame_event(&mut bad_json.as_slice()),
            FrameEvent::Err(e) if e.code.as_deref() == Some("E25")
        ));
    }
}
