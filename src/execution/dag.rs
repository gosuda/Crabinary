use super::json_out::{Value, object, to_line};
use super::{
    CliCommand, CliOutcome, CliRequest, CrabinaryError, Result, generator,
    inputs::{self, Options},
    invalid, io, is_json_format, permit,
    policy::{AdmittedPolicy, DemandEvent, DemandObservation},
    projection::{
        FORMAT_VERSION, ObjectIdentity, ProjectionKey, ProjectionOrigin, QUERY_KIND,
        SymbolOwnership, SymbolProjection, object_identities,
    },
    relink,
    stored::{self, Environment, TOOL, Validation, digest},
    test_runner, text,
};
use crate::adapter::{
    ArtifactKind, CodegenPath, CompileUnitRequest, CompiledResponse, FallbackReason, I09Summary,
    I10Summary, RepackEvidence, ReuseDecision, SealedReadLog, SnapshotHash, UnitId,
    WorkExplanationRecord, WorkspaceTrust,
};
use crate::cache::{
    CachePublishStatus, ComparisonLease, GenerationLease, GenerationManifest, GenerationRequest,
    GenerationStore, K1Input, LookupResult, MANIFEST_FORMAT_VERSION, OrderedValidationOutcome,
    PublishOutcome, ReadOutcome, RejectionReason, StoredArtifactEntry, UpstreamArtifactKey,
    compute_k1, hash_dir_tree, remap_to_logical, validate_ordered,
};
use crate::codegen_policy::AdapterClient;
use crate::measurement::parse_proc_stat_ticks;
use crate::plan::{BuildPlan, LtoMode, PlanCommand, PlannedUnit, TargetKind, UnitMode};
use crate::wire::{StrListView, WireReader, WireWriter};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{Read as _, Write as _};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Product {
    pub path: PathBuf,
    pub pinned: Option<File>,
    pub(super) runner: Option<test_runner::PreparedRunner>,
    libraries: Vec<PathBuf>,
    pub lease: Option<GenerationLease>,
    pub directives: Option<String>,
    pub failed: bool,
    pub fresh: bool,
    pub messages: Vec<u8>,
    compiler_output: String,
    pub records: Vec<WorkExplanationRecord>,
    pub(super) interface: SnapshotHash,
    cutoff: bool,
    changed_dependency: Option<UnitId>,
    pending_projections: Vec<PendingProjection>,
}

pub(super) type Products = HashMap<UnitId, Product>;

pub(super) struct Build<'a> {
    pub root: &'a Path,
    pub invocation_dir: PathBuf,
    pub target: PathBuf,
    pub plan: BuildPlan,
    pub store: GenerationStore,
    pub jobs: usize,
    pub permits: permit::PermitPool,
    pub cfg: String,
    pub config_env: Environment,
    pub adapter: PathBuf,
    pub request_id: u64,
    pub options: &'a Options<'a>,
    pub trust: WorkspaceTrust,
    pub policy: AdmittedPolicy,
}

pub(super) struct Invocation<'a> {
    pub unit: &'a PlannedUnit,
    pub name: String,
    pub env: Environment,
    pub args: Vec<String>,
    pub externs: Vec<String>,
    dir: PathBuf,
    pub(super) primary: PathBuf,
    check: bool,
    executable: bool,
    native: Option<relink::NativeFingerprint>,
}

fn profile(unit: &PlannedUnit) -> &str {
    match unit.profile.profile_name.as_str() {
        "test" | "dev" => "debug",
        "bench" => "release",
        other => other,
    }
}

const EXECUTABLE_SUFFIX: &str = "-crabinary-executable";

fn library_extensions(unit: &PlannedUnit, check: bool) -> impl Iterator<Item = &'static str> {
    let mut rlib = false;
    let mut archive = false;
    let mut shared = false;
    if !check {
        for ty in &unit.crate_types {
            match ty.as_str() {
                "lib" | "rlib" => rlib = true,
                "staticlib" => archive = true,
                _ => shared = true,
            }
        }
    }
    [
        (check, "rmeta"),
        (rlib, "rlib"),
        (archive, "a"),
        (shared, "so"),
    ]
    .into_iter()
    .filter_map(|(requested, extension)| requested.then_some(extension))
}

fn is_library_unit(unit: &PlannedUnit) -> bool {
    matches!(unit.kind, TargetKind::Lib | TargetKind::ProcMacro) && unit.mode == UnitMode::Normal
}

fn compiler_args(unit: &PlannedUnit) -> Vec<String> {
    let p = &unit.profile;
    let mut args = vec![
        format!("--edition={}", unit.edition),
        format!("-Cmetadata={}", &unit.unit_id.0.to_string()[..16]),
        format!("-Cdebuginfo={}", p.debug_str()),
        format!("-Cdebug-assertions={}", p.debug_assertions),
        format!("-Coverflow-checks={}", p.overflow_checks),
    ];
    match unit.mode {
        UnitMode::Harness => args.push("--test".to_owned()),
        UnitMode::CustomHarness => args.push("--crate-type=bin".to_owned()),
        UnitMode::Normal => args.push(format!("--crate-type={}", unit.crate_types.join(","))),
        UnitMode::DocTest => {}
    }
    if p.opt_level != 0 || p.opt_level_explicit {
        args.push(format!("-Copt-level={}", p.opt_level_str()));
    }
    if p.panic.is_abort() && !unit.is_test {
        args.push("-Cpanic=abort".to_owned());
    }
    match p.lto {
        LtoMode::Off => args.push("-Clto=off".to_owned()),
        LtoMode::Thin => args.push("-Clto=thin".to_owned()),
        LtoMode::Fat => args.push("-Clto=fat".to_owned()),
        _ => {}
    }
    for (k, v) in &p.codegen {
        args.push(format!("-C{k}={v}"));
    }
    for cfg in &unit.cfg {
        if cfg != "test" || unit.mode == UnitMode::CustomHarness {
            args.push(format!("--cfg={cfg}"));
        }
    }
    args.extend_from_slice(&unit.rustflags);
    args
}

fn list<'a>(buf: &'a mut Vec<u8>, items: &[&str]) -> Result<StrListView<'a>> {
    StrListView::encode_slice(items, &mut WireWriter::new(buf))?;
    StrListView::decode(&mut WireReader::new(buf))
}

fn artifact_kind(path: &Path) -> ArtifactKind {
    match path.extension().and_then(|ext| ext.to_str()) {
        Some("rlib") => ArtifactKind::Rlib,
        Some("rmeta") => ArtifactKind::Rmeta,
        _ => ArtifactKind::Other,
    }
}

fn projection_logical(
    inv: &Invocation<'_>,
    root: &Path,
    target: &Path,
    key_digest: &SnapshotHash,
) -> String {
    let path = inv.dir.join(format!(
        "{QUERY_KIND}-v{FORMAT_VERSION}-{key_digest}.projection"
    ));
    remap_to_logical(&path, root, target)
}

fn stored_object_bytes(lease: &GenerationLease) -> Result<Vec<Vec<u8>>> {
    let manifest = lease.manifest();
    let mut objects = Vec::new();
    for entry in &manifest.artifacts {
        if entry.kind == ArtifactKind::Object && entry.mandatory && !entry.optional_omitted {
            let ReadOutcome::Stored(bytes) = lease.read_optional_artifact(entry) else {
                return Err(invalid("missing stored object artifact"));
            };
            objects.push(bytes);
        }
    }
    Ok(objects)
}

fn resolve_projection(
    lease: &GenerationLease,
    key: &ProjectionKey,
    logical: &str,
) -> Result<(SymbolProjection, ProjectionOrigin)> {
    let entry = lease
        .manifest()
        .artifacts
        .iter()
        .find(|entry| !entry.mandatory && entry.logical_path == logical);
    let read = entry.map_or(ReadOutcome::Incomplete, |entry| {
        lease.read_optional_artifact(entry)
    });
    let rejected = match read {
        ReadOutcome::Stored(bytes) => {
            if let Ok(projection) = SymbolProjection::consume(bytes, key) {
                return Ok((projection, ProjectionOrigin::Stored));
            }
            true
        }
        ReadOutcome::Rejected(_) => true,
        ReadOutcome::Incomplete | ReadOutcome::IntentionallyOmitted => false,
    };
    let owned = stored_object_bytes(lease)?;
    let objects: Vec<_> = owned.iter().map(Vec::as_slice).collect();
    let origin = if rejected {
        ProjectionOrigin::RecomputedRejected
    } else {
        ProjectionOrigin::Recomputed
    };
    Ok((SymbolProjection::recompute(key, &objects)?, origin))
}

fn copy_library_output(src: &Path, dst: &Path) -> Result<()> {
    if let Some(parent) = dst.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(io)?;
    }
    let name = dst
        .file_name()
        .ok_or_else(|| invalid("library output has no file name"))?;
    let mut temp_name = name.to_os_string();
    temp_name.push(".crabinary-tmp");
    let temp = dst.with_file_name(temp_name);
    if let Err(error) = fs::copy(src, &temp).and_then(|_| fs::rename(&temp, dst)) {
        let _ = fs::remove_file(&temp);
        return Err(io(error));
    }
    Ok(())
}

struct PublicationInput<'a> {
    summaries: &'a (I09Summary, I10Summary),
    files: &'a [(ArtifactKind, PathBuf)],
    omission: Option<StoredArtifactEntry>,
}

struct PendingProjection {
    manifest: GenerationManifest,
    projection: SymbolProjection,
    observation: Option<DemandRecord>,
}

struct DemandRecord {
    identity: SnapshotHash,
    event: DemandEvent,
    stored: bool,
    encoded_len: usize,
    recompute_cpu_ns: Option<u64>,
    validate_read_cpu_ns: Option<u64>,
    maintenance_cpu_ns: u64,
    additional_physical_bytes: Option<u64>,
}

pub(super) fn thread_cpu_time() -> Result<Duration> {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    Duration::try_from(now).map_err(|_| invalid("invalid thread CPU clock"))
}

pub(super) fn cpu_ns_since(start: Duration) -> Result<u64> {
    let elapsed = thread_cpu_time()?.saturating_sub(start);
    Ok(u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX))
}

pub(super) fn child_cpu_time(pid: u32) -> Result<Duration> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).map_err(io)?;
    let sample = parse_proc_stat_ticks(&stat)?;
    let ticks = sample
        .utime_ticks
        .saturating_add(sample.stime_ticks)
        .saturating_add(sample.cutime_ticks)
        .saturating_add(sample.cstime_ticks);
    let hz = rustix::param::clock_ticks_per_second();
    let nanos = u128::from(ticks) * 1_000_000_000 / u128::from(hz);
    Ok(Duration::from_nanos(
        u64::try_from(nanos).unwrap_or(u64::MAX),
    ))
}

fn demand_costs(origin: ProjectionOrigin, elapsed: u64) -> (Option<u64>, Option<u64>) {
    match origin {
        ProjectionOrigin::Stored => (None, Some(elapsed)),
        ProjectionOrigin::Recomputed | ProjectionOrigin::RecomputedRejected => {
            (Some(elapsed), None)
        }
    }
}

fn demand_event(origin: ProjectionOrigin, stored: bool, prior: u32) -> DemandEvent {
    match origin {
        ProjectionOrigin::RecomputedRejected => DemandEvent::Invalidation,
        ProjectionOrigin::Recomputed if prior == 0 => DemandEvent::FirstDemand { stored },
        ProjectionOrigin::Stored | ProjectionOrigin::Recomputed => DemandEvent::ValidConsumption,
    }
}

fn absolute(root: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    }
}

fn target_kind_label(kind: TargetKind) -> &'static str {
    match kind {
        TargetKind::Lib => "lib",
        TargetKind::ProcMacro => "proc-macro",
        TargetKind::Bin => "bin",
        TargetKind::IntegrationTest => "test",
        TargetKind::Example => "example",
        TargetKind::Bench => "bench",
        TargetKind::BuildScript => "custom-build",
    }
}

fn package_id(unit: &PlannedUnit, root: &Path) -> String {
    let origin = unit.source.clone().unwrap_or_else(|| {
        format!(
            "path+file://{}",
            absolute(root, &unit.manifest_dir).display()
        )
    });
    let name = &unit.package_name;
    let version = &unit.package_version;
    format!("{name} {version} ({origin})")
}

fn target_json(build: &Build<'_>, unit: &PlannedUnit) -> Result<Value> {
    let src = absolute(build.root, &unit.crate_root);
    Ok(object([
        ("kind", vec![target_kind_label(unit.kind)].into()),
        ("crate_types", unit.crate_types.clone().into()),
        ("name", unit.target_name.clone().into()),
        ("src_path", text(&src)?.into()),
    ]))
}

fn profile_json(unit: &PlannedUnit) -> Value {
    object([
        ("opt_level", unit.profile.opt_level_str().into()),
        ("debuginfo", u64::from(unit.profile.debug).into()),
        ("debug_assertions", unit.profile.debug_assertions.into()),
        ("overflow_checks", unit.profile.overflow_checks.into()),
        ("test", unit.is_test.into()),
    ])
}

fn unit_check(build: &Build<'_>, unit: &PlannedUnit) -> bool {
    build.plan.command == PlanCommand::Check && !unit.is_host
}

struct Report<'a> {
    messages: &'a mut Vec<u8>,
    output: &'a mut String,
    audience: Audience<'a>,
}

enum Audience<'a> {
    Human,
    Cargo,
    Shared(&'a mut String),
}

impl Report<'_> {
    fn completed_product(
        &mut self,
        result: Result<Product>,
        failure: &mut Option<CrabinaryError>,
    ) -> Option<Product> {
        match result {
            Ok(product) => Some(product),
            Err(error) => {
                if let Some(previous) = failure.replace(error) {
                    self.messages.extend_from_slice(b"crabinary: ");
                    self.messages
                        .extend_from_slice(previous.to_string().as_bytes());
                    self.messages.push(b'\n');
                }
                None
            }
        }
    }

    fn append(&mut self, build: &Build<'_>, unit: &PlannedUnit, product: &Product) -> Result<()> {
        if !matches!(self.audience, Audience::Human) && !product.failed {
            push_json(self.output, &artifact_record(build, unit, product)?);
        }
        for raw in product.compiler_output.split_inclusive('\n') {
            let line = raw.trim_end();
            let Some(rendered) = crate::lsp::rendered_diagnostic(line) else {
                self.messages.extend_from_slice(raw.as_bytes());
                continue;
            };
            self.messages.extend_from_slice(rendered.as_bytes());
            if matches!(self.audience, Audience::Human) {
                continue;
            }
            let start = self.output.len();
            self.output
                .push_str("{\"reason\":\"compiler-message\",\"package_id\":");
            self.output
                .push_str(&to_line(&package_id(unit, build.root).into()));
            self.output.push_str(",\"target\":");
            self.output.push_str(&to_line(&target_json(build, unit)?));
            self.output.push_str(",\"message\":");
            self.output.push_str(line);
            self.output.push_str("}\n");
            if let Audience::Shared(diagnostics) = &mut self.audience {
                diagnostics.push_str(&self.output[start..]);
            }
        }
        self.messages.extend_from_slice(&product.messages);
        Ok(())
    }
}

fn artifact_record(build: &Build<'_>, unit: &PlannedUnit, product: &Product) -> Result<Value> {
    let check = unit_check(build, unit);
    let library = is_library_unit(unit);
    let executable = !library && !check && unit.kind != TargetKind::BuildScript;
    let filename = |path: &Path| text(&absolute(build.root, path)).map(str::to_owned);
    let filenames = if !product.libraries.is_empty() {
        product
            .libraries
            .iter()
            .map(|path| filename(path))
            .collect::<Result<Vec<_>>>()?
    } else if library {
        library_extensions(unit, check)
            .map(|extension| filename(&product.path.with_extension(extension)))
            .collect::<Result<Vec<_>>>()?
    } else {
        vec![filename(&product.path)?]
    };
    let executable_path = if executable && product.path.is_file() {
        Some(text(&absolute(build.root, &product.path))?.to_owned())
    } else {
        None
    };
    Ok(object([
        ("reason", "compiler-artifact".into()),
        ("package_id", package_id(unit, build.root).into()),
        ("target", target_json(build, unit)?),
        ("profile", profile_json(unit)),
        ("features", unit.features.clone().into()),
        ("filenames", filenames.into()),
        ("executable", executable_path.into()),
        ("fresh", product.fresh.into()),
    ]))
}

fn push_json(output: &mut String, value: &Value) {
    output.push_str(&to_line(value));
    output.push('\n');
}

impl Build<'_> {
    pub fn record(
        &self,
        unit: &PlannedUnit,
        stage: &str,
        decision: ReuseDecision,
        first_changed_input: Option<String>,
    ) -> WorkExplanationRecord {
        let mut change_path: Vec<_> = first_changed_input.iter().cloned().collect();
        change_path.push(unit.target_name.clone());
        WorkExplanationRecord {
            request_id: self.request_id,
            unit_id: unit.unit_id,
            stage: stage.to_owned(),
            first_changed_input,
            change_path,
            decision,
            fallback: match unit.codegen_path {
                CodegenPath::Reference(reason) => Some(reason),
                CodegenPath::DevPolicy { .. } => None,
            },
            cpu_time: Duration::ZERO,
            elapsed_time: Duration::ZERO,
            additional_bytes: 0,
        }
    }

    pub fn unit(&self, id: UnitId) -> &PlannedUnit {
        self.plan
            .units
            .iter()
            .find(|u| u.unit_id == id)
            .unwrap_or_else(|| unreachable!("planner emitted an unknown unit"))
    }

    pub fn invocation<'a>(
        &self,
        unit: &'a PlannedUnit,
        products: &Products,
    ) -> Result<Invocation<'a>> {
        let name = unit.target_name.replace('-', "_");
        let check = self.plan.command == PlanCommand::Check && !unit.is_host;
        let lib = is_library_unit(unit);
        let executable = !lib && !check;
        let suffix = if check { "check" } else { "native" };
        let dir = self
            .options
            .build_dir()
            .join(profile(unit))
            .join("deps")
            .join(format!("{}-{suffix}", unit.unit_id.0));
        let filename = if executable {
            format!("{name}{EXECUTABLE_SUFFIX}")
        } else {
            let extension = library_extensions(unit, check)
                .next()
                .ok_or_else(|| invalid("missing library crate type"))?;
            format!("lib{name}.{extension}")
        };
        let mut env = generator::environment(self, unit, &name)?;
        for (k, v) in &self.config_env {
            if !matches!(
                k.as_str(),
                "RUSTC_BOOTSTRAP" | "LD_LIBRARY_PATH" | "LD_PRELOAD"
            ) {
                env.entry(k.clone()).or_insert_with(|| v.clone());
            }
        }
        let mut args = compiler_args(unit);
        if executable && unit.mode != UnitMode::DocTest {
            args.push(format!("-Cextra-filename={EXECUTABLE_SUFFIX}"));
        }
        if unit.mode != UnitMode::DocTest {
            args.push("--error-format=json".to_owned());
        }
        let mut externs = Vec::new();
        let generated_start = args.len();
        for dep in &unit.deps {
            let producer = self.unit(*dep);
            let product = &products[dep];
            if let Some(ref data) = product.directives {
                generator::apply(unit, producer, data, &mut env, &mut args)?;
            }
            if producer.kind == TargetKind::Bin && unit.is_test {
                env.insert(
                    format!("CARGO_BIN_EXE_{}", producer.target_name),
                    text(&product.path)?.to_owned(),
                );
            }
        }
        env.retain(|key, _| !AdmittedPolicy::is_environment_control(key));
        self.propagate_links(unit, products, &mut args)?;
        let generated_end = args.len();
        for ext in &unit.externs {
            externs.push(ext.name.replace('-', "_"));
            externs.push(text(&products[&ext.unit_id].path)?.to_owned());
        }
        let mut pending: Vec<_> = unit.externs.iter().map(|e| e.unit_id).collect();
        let mut visited = std::collections::HashSet::new();
        while let Some(id) = pending.pop() {
            if !visited.insert(id) {
                continue;
            }
            let path = &products[&id].path;
            args.push(format!(
                "-Ldependency={}",
                text(
                    path.parent()
                        .ok_or_else(|| invalid("missing dependency directory"))?
                )?
            ));
            pending.extend(self.unit(id).externs.iter().map(|ext| ext.unit_id));
        }
        let mut invocation = Invocation {
            unit,
            name,
            env,
            args,
            externs,
            primary: dir.join(filename),
            dir,
            check,
            executable,
            native: None,
        };
        invocation.native = if check
            || executable
            || !lib
            || !library_extensions(unit, false).any(|extension| extension == "so")
        {
            None
        } else if relink::has_native_control(&invocation.args[generated_start..generated_end]) {
            Some(relink::NativeFingerprint::Unprovable)
        } else {
            relink::native_fingerprint(&invocation.args)
        };
        Ok(invocation)
    }

    fn propagate_links(
        &self,
        unit: &PlannedUnit,
        products: &Products,
        args: &mut Vec<String>,
    ) -> Result<()> {
        if unit.kind == TargetKind::BuildScript {
            return Ok(());
        }
        let mut seen = std::collections::HashSet::new();
        let mut stack: Vec<UnitId> = unit.deps.clone();
        let direct: std::collections::HashSet<UnitId> = unit.deps.iter().copied().collect();
        while let Some(id) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            let producer = self.unit(id);
            if producer.kind == TargetKind::BuildScript {
                if !direct.contains(&id)
                    && let Some(data) = products.get(&id).and_then(|p| p.directives.as_deref())
                {
                    generator::apply_links(data, args)?;
                }
            } else if !producer.is_host {
                stack.extend(producer.deps.iter().copied());
            }
        }
        Ok(())
    }

    fn compile(
        &self,
        inv: &Invocation<'_>,
        proof: Option<RepackEvidence<'_>>,
    ) -> Result<(CompiledResponse, Duration)> {
        let unit = inv.unit;
        let mut a = Vec::new();
        let mut b = Vec::new();
        let mut c = Vec::new();
        let vars: Vec<_> = inv
            .env
            .iter()
            .flat_map(|(k, v)| [k.as_str(), v.as_str()])
            .collect();
        let crate_root = self.root.join(&unit.crate_root);
        let link_args;
        let rustc_args: &[String] = if inv.executable {
            link_args = relink::compile_args(&inv.args);
            &link_args
        } else {
            &inv.args
        };
        let req = CompileUnitRequest {
            unit_id: unit.unit_id,
            config_id: unit.config_id,
            snapshot: self.plan.snapshot,
            codegen_path: unit.codegen_path,
            crate_name: &inv.name,
            crate_root: text(&crate_root)?,
            out_dir: text(&inv.dir)?,
            emit_kind: inv.emit(),
            sysroot: None,
            rustc_args: list(
                &mut a,
                &rustc_args.iter().map(String::as_str).collect::<Vec<_>>(),
            )?,
            env_pairs: list(&mut b, &vars)?,
            extern_rlibs: list(
                &mut c,
                &inv.externs.iter().map(String::as_str).collect::<Vec<_>>(),
            )?,
            repack_svh: proof,
            dev_queries: None,
            check_only: inv.check,
        };
        let extra_env: Vec<_> = self
            .config_env
            .iter()
            .filter(|(key, _)| key.as_str() != "CRABINARY_OBSERVE_FILE")
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let mut extra_env = extra_env;
        extra_env.push(("CRABINARY_ADAPTER_BIN", text(&self.adapter)?));
        let capture_path;
        let link_path;
        if inv.executable {
            capture_path = relink::capture_env(self.options.build_dir(), &inv.dir, &inv.args)?;
            link_path = inv.dir.join("link");
            extra_env.extend([
                ("PATH", capture_path.as_str()),
                ("CRABINARY_LINK_RECORD", text(&link_path)?),
            ]);
        }
        let mut command = std::process::Command::new(&self.adapter);
        command
            .arg("--ipc")
            .envs(extra_env)
            .env_remove("CRABINARY_LSP_TRUSTED_ROOT");
        AdmittedPolicy::isolate_child_environment(&mut command);
        AdapterClient::compile_cancellable(
            &self.adapter,
            &mut command,
            &req,
            self.options.cancellation,
            |child| child_cpu_time(child.id()),
        )
    }

    fn check_cancelled(&self) -> Result<()> {
        if self.options.cancelled() {
            return Err(CrabinaryError::Cancelled);
        }
        Ok(())
    }

    fn build_unit(
        &self,
        unit: &PlannedUnit,
        products: &Products,
        permit: &mut permit::PermitGuard,
    ) -> Result<Product> {
        self.check_cancelled()?;
        let start = Instant::now();
        let cpu = thread_cpu_time()?;
        let inv = self.invocation(unit, products)?;
        let root_library = is_library_unit(unit) && self.plan.roots.contains(&unit.unit_id);
        let mut product = Product {
            path: inv.primary.clone(),
            ..Product::default()
        };
        if root_library {
            let dir = self.target.join(profile(unit));
            product.libraries = library_extensions(unit, inv.check)
                .map(|extension| dir.join(format!("lib{}.{extension}", inv.name)))
                .collect();
        }
        let before = allocated_bytes(&inv.dir, &product.libraries)?;
        let (mut record, compiled) = self.compile_product(&inv, products, &mut product)?;
        if !product.failed {
            product.fresh = !compiled;
            product.interface = SnapshotHash::from_bytes(
                fs::read(inv.dir.join("interface"))
                    .map_err(io)?
                    .try_into()
                    .map_err(|_| invalid("malformed interface proof"))?,
            );
            for dst in &product.libraries {
                let name = dst
                    .file_name()
                    .ok_or_else(|| invalid("library output has no file name"))?;
                let src = inv.dir.join(name);
                if !dst.is_file() || digest(dst)? != digest(&src)? {
                    copy_library_output(&src, dst)?;
                }
            }
        }
        record.additional_bytes =
            allocated_bytes(&inv.dir, &product.libraries)?.saturating_sub(before);
        record.elapsed_time = start.elapsed();
        record.cpu_time += thread_cpu_time()?.saturating_sub(cpu);
        product.records.push(record);
        if !product.failed && !inv.check {
            self.track_projection(&inv, &mut product)?;
        }
        if !product.failed && inv.executable {
            self.finish_executable(&inv, products, &mut product, permit)?;
        }
        Ok(product)
    }

    pub(super) fn k1(
        &self,
        inv: &Invocation<'_>,
        products: &Products,
    ) -> Result<(SnapshotHash, CodegenPath)> {
        let unit = inv.unit;
        let upstream: Vec<_> = unit
            .externs
            .iter()
            .map(|e| UpstreamArtifactKey {
                crate_name: &e.name,
                k1: e.unit_id.0,
                artifact_digest: products[&e.unit_id].interface,
            })
            .collect();
        let mut args: Vec<_> = inv.args.iter().map(String::as_str).collect();
        args.push(inv.emit());
        let out_dir_hash = if !unit.out_dir_rel.is_empty() && unit.kind != TargetKind::BuildScript {
            hash_dir_tree(&self.options.build_dir().join(&unit.out_dir_rel))?
        } else {
            SnapshotHash::ZERO
        };
        let planned = compute_k1(&K1Input {
            tool_version: TOOL,
            unit_id: unit.unit_id,
            config_id: unit.config_id,
            codegen_path: unit.codegen_path,
            workspace_root: self.root,
            target_dir: self.options.build_dir(),
            crate_root: &self.root.join(&unit.crate_root),
            out_dir_hash,
            rustc_args: &args,
            env_pairs: &inv
                .env
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect::<Vec<_>>(),
            upstream: &upstream,
        });
        let mut key = blake3::Hasher::new();
        key.update(b"crabinary-execution-grant-v1")
            .update(planned.as_bytes());
        if let Some(grant) = self.trust.grant() {
            key.update(&[1, grant.capabilities()])
                .update(grant.workspace_root.as_os_str().as_encoded_bytes());
        } else {
            key.update(&[0]);
        }
        let native = inv.native;
        if let Some(relink::NativeFingerprint::Proven(digest)) = native {
            key.update(b"native-link-proven-v1");
            key.update(digest.as_bytes());
        }
        Ok((
            SnapshotHash::from_bytes(*key.finalize().as_bytes()),
            unit.codegen_path,
        ))
    }

    fn lookup(
        &self,
        inv: &Invocation<'_>,
        request: GenerationRequest<'_>,
        validation: &mut Validation<'_>,
    ) -> Result<LookupResult> {
        if matches!(inv.native, Some(relink::NativeFingerprint::Unprovable)) {
            return Ok(LookupResult {
                decision: ReuseDecision::RecomputedForced,
                outcome: ReadOutcome::Rejected(RejectionReason::UnverifiableInput),
                comparison: None,
                first_changed_input: None,
                isolated_path: None,
            });
        }
        let result = self.store.lookup_k1(request, validation)?;
        if !matches!(request.codegen_path, CodegenPath::DevPolicy { .. })
            || !matches!(result.outcome, ReadOutcome::Incomplete)
        {
            return Ok(result);
        }
        let mut tag = [0];
        let Some(reason) = read_evidence(&inv.dir.with_extension("route"), &mut tag)
            .and_then(|()| FallbackReason::from_tag(tag[0]))
        else {
            return Ok(result);
        };
        let fallback = self
            .store
            .lookup_k1(reference_request(request, reason), validation)?;
        if matches!(fallback.outcome, ReadOutcome::Stored(_)) {
            Ok(fallback)
        } else {
            Ok(result)
        }
    }

    fn compile_product(
        &self,
        inv: &Invocation<'_>,
        products: &Products,
        product: &mut Product,
    ) -> Result<(WorkExplanationRecord, bool)> {
        let unit = inv.unit;
        let native = inv.native;
        let (k1, codegen_path) = self.k1(inv, products)?;
        let mandatory = if inv.executable {
            inv.dir.join("link")
        } else {
            inv.primary.clone()
        };
        let kind = artifact_kind(&mandatory);
        let logical = remap_to_logical(&mandatory, self.root, self.options.build_dir());
        let parents: Vec<_> = unit
            .deps
            .iter()
            .filter(|id| !unit.externs.iter().any(|e| e.unit_id == **id))
            .filter_map(|id| products[id].lease.as_ref())
            .collect();
        let required = [(kind, logical.as_str())];
        let request = GenerationRequest {
            k1,
            unit_id: unit.unit_id,
            config_id: unit.config_id,
            tool_version: TOOL,
            codegen_path,
            required_outputs: &required,
            predecessors: &parents,
        };
        let interfaces: BTreeMap<_, _> = products
            .values()
            .map(|p| (p.path.clone(), p.interface))
            .collect();
        let mut validation = Validation {
            root: self.root,
            target: self.options.build_dir(),
            final_target: &self.target,
            env: &inv.env,
            interfaces: &interfaces,
        };
        let lookup = self.lookup(inv, request, &mut validation)?;
        let LookupResult {
            decision,
            outcome,
            comparison,
            first_changed_input,
            ..
        } = lookup;
        let mut record = self.record(
            unit,
            if inv.check { "semantic" } else { "object" },
            decision,
            first_changed_input,
        );
        if let ReadOutcome::Stored(lease) = outcome {
            if let CodegenPath::Reference(reason) = lease.manifest().codegen_path {
                record.fallback = Some(reason);
            }
            validation.materialize(&lease)?;
            product.compiler_output =
                fs::read_to_string(inv.dir.join("diagnostics")).map_err(io)?;
            product.lease = Some(lease);
            if unit.externs.iter().any(|e| products[&e.unit_id].cutoff) {
                record.decision = ReuseDecision::EarlyCutoffValidated;
                product.cutoff = true;
            }
            return Ok((record, false));
        }
        let edges = dependency_edges(unit, products);
        if record.first_changed_input.is_none() && !edges.is_empty() {
            product.changed_dependency = changed_dependency(&inv.dir, &edges);
        }
        let task = MissTask {
            build: self,
            inv,
            request,
            comparison,
            edges,
            native,
        };
        let result = task.run(&mut validation, &mut product.messages)?;
        record.cpu_time = result.cpu;
        product.compiler_output = result.messages;
        product.cutoff = result.cutoff;
        product.lease = result.lease;
        record.fallback = result.fallback;
        if result.forced {
            record.decision = ReuseDecision::RecomputedForced;
        }
        product.failed = result.failed;
        Ok((record, true))
    }

    fn finish_executable(
        &self,
        inv: &Invocation<'_>,
        products: &Products,
        product: &mut Product,
        permit: &mut permit::PermitGuard,
    ) -> Result<()> {
        let unit = inv.unit;
        let started = Instant::now();
        let cpu = thread_cpu_time()?;
        let destination = (unit.kind != TargetKind::BuildScript && unit.mode == UnitMode::Normal)
            .then(|| {
                let mut dst = self.target.join(profile(unit));
                if unit.kind == TargetKind::Example {
                    dst.push("examples");
                }
                dst.join(&unit.target_name)
            });
        let before = allocated_bytes(&inv.dir, destination.as_deref())?;
        let source = if product.fresh {
            relink::Source::Cached(&inv.args)
        } else {
            relink::Source::Captured
        };
        let (linked, link_cpu, captured_elapsed) = relink::finish(
            (self.options.build_dir(), &inv.dir),
            &inv.primary,
            source,
            |inputs| {
                let pending = &mut product.pending_projections;
                let mut symbols = self.library_projections(products, inputs, pending)?;
                if symbols.is_empty()
                    && let Some(lease) = &product.lease
                    && let Some(names) = self.consume_link_projection(inv, lease, pending)?
                {
                    symbols.push((inv.primary.clone(), names));
                }
                Ok(symbols)
            },
        )?;
        if !product.fresh
            && let Some(compile) = product.records.last_mut()
        {
            compile.cpu_time = compile.cpu_time.saturating_sub(link_cpu);
            compile.elapsed_time = compile.elapsed_time.saturating_sub(captured_elapsed);
        }
        let decision = if linked {
            ReuseDecision::RecomputedInputChanged
        } else {
            ReuseDecision::CacheHit
        };
        let mut record = self.record(unit, "link", decision, None);
        record.cpu_time = link_cpu;
        if let Some(dst) = &destination {
            if linked || !dst.is_file() || digest(dst)? != digest(&product.path)? {
                GenerationStore::materialize_executable(&product.path, dst)?;
            }
            product.path.clone_from(dst);
        }
        record.additional_bytes =
            allocated_bytes(&inv.dir, destination.as_deref())?.saturating_sub(before);
        record.elapsed_time = started.elapsed() + captured_elapsed;
        record.cpu_time += thread_cpu_time()?.saturating_sub(cpu);
        product.records.push(record);
        if unit.kind == TargetKind::BuildScript {
            let run_env = generator::run_environment(unit, &inv.env);
            generator::run(self, unit, &run_env, product, permit)?;
        } else if self.plan.roots.contains(&unit.unit_id)
            && (self.plan.command == PlanCommand::Run
                || (self.plan.command == PlanCommand::Test
                    && !self.plan.no_run
                    && matches!(unit.mode, UnitMode::Harness | UnitMode::CustomHarness)))
        {
            product.pinned = Some(File::open(&product.path).map_err(io)?);
        }
        Ok(())
    }

    fn library_projections(
        &self,
        products: &Products,
        inputs: &[PathBuf],
        pending: &mut Vec<PendingProjection>,
    ) -> Result<Vec<(PathBuf, Vec<String>)>> {
        let mut comparisons = Vec::new();
        let mut visited = std::collections::HashSet::new();
        for path in inputs {
            if path.extension().is_none_or(|ext| ext != "rlib") || !visited.insert(path) {
                continue;
            }
            let Some((id, library)) = products.iter().find(|(_, item)| item.path == *path) else {
                continue;
            };
            let Some(lease) = library.lease.as_ref() else {
                continue;
            };
            let logical = remap_to_logical(path, self.root, self.options.build_dir());
            let Some(archive) = lease.manifest().artifacts.iter().find(|entry| {
                entry.kind == ArtifactKind::Rlib && entry.mandatory && entry.logical_path == logical
            }) else {
                continue;
            };
            if digest(path)? != archive.blob_digest {
                return Err(invalid("library changed before symbol comparison"));
            }
            let library_inv = self.invocation(self.unit(*id), products)?;
            if let Some(names) = self.consume_link_projection(&library_inv, lease, pending)? {
                comparisons.push((path.clone(), names));
            }
        }
        Ok(comparisons)
    }

    fn consume_link_projection(
        &self,
        inv: &Invocation<'_>,
        lease: &GenerationLease,
        pending: &mut Vec<PendingProjection>,
    ) -> Result<Option<Vec<String>>> {
        let manifest = lease.manifest();
        let Some((key, key_digest)) = self.projection_key(manifest) else {
            return Ok(None);
        };
        let logical = projection_logical(inv, self.root, self.options.build_dir(), &key_digest);
        let started = thread_cpu_time()?;
        let (mut projection, origin) = resolve_projection(lease, &key, &logical)?;
        let elapsed = cpu_ns_since(started)?;
        if projection.key_digest() != key_digest {
            return Err(invalid("symbol projection key mismatch"));
        }
        let encoded_len = projection.as_bytes().len();
        let (decision, prior) = self
            .policy
            .decide_demand(key_digest, QUERY_KIND, encoded_len)?;
        let (recompute_cpu_ns, validate_read_cpu_ns) = demand_costs(origin, elapsed);
        let stored = origin == ProjectionOrigin::Stored;
        let mut observation = DemandRecord {
            identity: key_digest,
            event: demand_event(origin, stored, prior),
            stored,
            encoded_len,
            recompute_cpu_ns,
            validate_read_cpu_ns,
            maintenance_cpu_ns: 0,
            additional_physical_bytes: None,
        };
        if !stored {
            let cost = self
                .policy
                .measure_projection(&key, &projection, manifest, &logical)?;
            observation.validate_read_cpu_ns = Some(cost.validate_read_cpu_ns);
            observation.maintenance_cpu_ns = cost.maintenance_cpu_ns;
            observation.additional_physical_bytes = Some(cost.additional_physical_bytes);
            if decision.should_store
                && self.policy.submit_projection(
                    key_digest,
                    decision,
                    encoded_len,
                    cost.additional_physical_bytes,
                )
            {
                let names = projection.take_names();
                pending.push(PendingProjection {
                    manifest: manifest.clone(),
                    projection,
                    observation: Some(observation),
                });
                return Ok(Some(names));
            }
        }
        self.record_demand(inv.unit.unit_id, &observation)?;
        Ok(Some(projection.take_names()))
    }

    fn projection_key(
        &self,
        manifest: &GenerationManifest,
    ) -> Option<(ProjectionKey, SnapshotHash)> {
        let identities = object_identities(&manifest.artifacts);
        if identities.is_empty() {
            return None;
        }
        let key = ProjectionKey::new(
            TOOL,
            &self.trust,
            SymbolOwnership::from_i10(&manifest.i10),
            identities,
        );
        let digest = key.digest();
        Some((key, digest))
    }

    fn track_projection(&self, inv: &Invocation<'_>, product: &mut Product) -> Result<()> {
        let Some((manifest, (key, key_digest))) = product.lease.as_ref().and_then(|lease| {
            let manifest = lease.manifest();
            self.projection_key(manifest).map(|key| (manifest, key))
        }) else {
            self.policy.invalidate_owner(inv.unit.unit_id);
            return Ok(());
        };
        let logical = projection_logical(inv, self.root, self.options.build_dir(), &key_digest);
        let existing = manifest
            .artifacts
            .iter()
            .find(|entry| entry.logical_path == logical);
        let stored = existing.is_some_and(|entry| !entry.optional_omitted);
        if inv.unit.kind == TargetKind::BuildScript
            && let Some(projection) = stored::pending_projection(&self.store, manifest, &key)?
        {
            product.pending_projections.push(PendingProjection {
                manifest: manifest.clone(),
                projection,
                observation: None,
            });
        }
        let encoded_len = existing.map_or(0, |entry| {
            usize::try_from(entry.byte_len).unwrap_or(usize::MAX)
        });
        self.record_demand(
            inv.unit.unit_id,
            &DemandRecord {
                identity: key_digest,
                event: DemandEvent::UnusedRequest,
                stored,
                encoded_len,
                recompute_cpu_ns: None,
                validate_read_cpu_ns: None,
                maintenance_cpu_ns: 0,
                additional_physical_bytes: None,
            },
        )
    }

    fn record_demand(&self, unit_id: UnitId, record: &DemandRecord) -> Result<()> {
        self.policy.stage_demand(
            unit_id,
            DemandObservation {
                key: record.identity,
                scope: self.policy.scope(),
                query_kind: QUERY_KIND,
                build_token: self.policy.build_token(),
                event: record.event,
                stored: record.stored,
                encoded_projection_bytes: record.encoded_len,
                recompute_cpu_ns: record.recompute_cpu_ns,
                validate_read_cpu_ns: record.validate_read_cpu_ns,
                maintenance_cpu_ns: record.maintenance_cpu_ns,
                additional_physical_bytes: record.additional_physical_bytes,
            },
        )
    }

    fn publish_projection(
        &self,
        inv: &Invocation<'_>,
        products: &Products,
        manifest: &GenerationManifest,
        projection: &SymbolProjection,
    ) -> Result<PublishOutcome> {
        let mandatory = if inv.executable {
            inv.dir.join("link")
        } else {
            inv.primary.clone()
        };
        let required_logical = remap_to_logical(&mandatory, self.root, self.options.build_dir());
        let kind = artifact_kind(&mandatory);
        let parents: Vec<_> = inv
            .unit
            .deps
            .iter()
            .filter(|id| !inv.unit.externs.iter().any(|ext| ext.unit_id == **id))
            .filter_map(|id| products[id].lease.as_ref())
            .collect();
        let required = [(kind, required_logical.as_str())];
        let request = GenerationRequest {
            k1: manifest.k1,
            unit_id: inv.unit.unit_id,
            config_id: inv.unit.config_id,
            tool_version: TOOL,
            codegen_path: manifest.codegen_path,
            required_outputs: &required,
            predecessors: &parents,
        };
        let mut next = manifest.clone();
        let mut staged = self.store.begin_stage(request)?;
        let bytes = projection.as_bytes();
        let entry = StoredArtifactEntry {
            kind: ArtifactKind::Other,
            logical_path: projection_logical(
                inv,
                self.root,
                self.options.build_dir(),
                &projection.key_digest(),
            ),
            blob_digest: staged.stage_blob_bytes(bytes)?,
            byte_len: u64::try_from(bytes.len())
                .map_err(|_| invalid("symbol projection too large"))?,
            mandatory: false,
            optional_omitted: false,
        };
        let position = next
            .artifacts
            .iter()
            .position(|artifact| artifact.logical_path == entry.logical_path);
        match position {
            Some(index) => next.artifacts[index] = entry,
            None => next.artifacts.push(entry),
        }
        let interfaces: BTreeMap<_, _> = products
            .values()
            .map(|item| (item.path.clone(), item.interface))
            .collect();
        let mut validation = Validation {
            root: self.root,
            target: self.options.build_dir(),
            final_target: &self.target,
            env: &inv.env,
            interfaces: &interfaces,
        };
        staged.commit(&next, || {
            Ok(matches!(
                validate_ordered(&next.read_log, &mut validation),
                OrderedValidationOutcome::AllMatched { .. }
            ))
        })
    }

    fn publish_pending(&self, products: &mut Products) -> Result<()> {
        let mut pending = HashMap::new();
        let mut deferred = Vec::new();
        for product in products.values_mut() {
            for item in product.pending_projections.drain(..) {
                if item.observation.is_some() {
                    pending.entry(item.projection.key_digest()).or_insert(item);
                } else {
                    deferred.push(item);
                }
            }
        }
        for candidate in self.policy.drain_optional_publications() {
            let Some(item) = pending.remove(&candidate.identity) else {
                continue;
            };
            self.check_cancelled()?;
            let started = thread_cpu_time()?;
            let stored = self.publish_leased_projection(products, &item)?;
            let mut observation = item.observation.ok_or_else(|| invalid("missing demand"))?;
            observation.maintenance_cpu_ns = observation
                .maintenance_cpu_ns
                .saturating_add(cpu_ns_since(started)?);
            observation.stored = stored;
            if matches!(observation.event, DemandEvent::FirstDemand { .. }) {
                observation.event = DemandEvent::FirstDemand { stored };
            }
            self.record_demand(item.manifest.unit_id, &observation)?;
        }
        for item in deferred {
            self.check_cancelled()?;
            self.publish_leased_projection(products, &item)?;
        }
        self.release_projection_readers(products)
    }

    fn release_projection_readers(&self, products: &mut Products) -> Result<()> {
        for unit in self.plan.units.iter().rev() {
            let Some(product) = products.get_mut(&unit.unit_id) else {
                continue;
            };
            let Some(lease) = product.lease.as_ref() else {
                continue;
            };
            let manifest = lease.manifest();
            if !manifest
                .artifacts
                .iter()
                .any(|entry| entry.optional_omitted)
            {
                continue;
            }
            let Some((key, identity)) = self.projection_key(manifest) else {
                continue;
            };
            let path = stored::pending_path(&self.store, manifest, identity);
            let generation = (manifest.k1, manifest.codegen_path);
            product.lease = None;
            if !path.try_exists().map_err(io)? {
                continue;
            }
            let inv = self.invocation(unit, products)?;
            let Some(lease) = self.lookup_unit_lease(&inv, products, generation)? else {
                continue;
            };
            let manifest = lease.manifest();
            if stored::pending_path(&self.store, manifest, identity) != path {
                continue;
            }
            let Some(projection) = stored::pending_projection(&self.store, manifest, &key)? else {
                continue;
            };
            let item = PendingProjection {
                manifest: manifest.clone(),
                projection,
                observation: None,
            };
            drop(lease);
            self.publish_leased_projection(products, &item)?;
        }
        Ok(())
    }

    fn publish_leased_projection(
        &self,
        products: &mut Products,
        pending: &PendingProjection,
    ) -> Result<bool> {
        let manifest = &pending.manifest;
        let unit = self.unit(manifest.unit_id);
        let inv = self.invocation(unit, products)?;
        if !predecessors_intact(&inv, products, manifest) {
            return Ok(false);
        }
        let identity = pending.projection.key_digest();
        let logical = projection_logical(&inv, self.root, self.options.build_dir(), &identity);
        let digest = SnapshotHash::hash_bytes(pending.projection.as_bytes());
        let product = products
            .get_mut(&unit.unit_id)
            .ok_or_else(|| invalid("missing projection owner"))?;
        let owner = product.lease.as_ref().is_some_and(|lease| {
            lease.gen_key() == manifest.generation_key() && lease.manifest().k1 == manifest.k1
        });
        if owner {
            product.lease = None;
        }
        let attempt = || self.publish_projection(&inv, products, manifest, &pending.projection);
        let result = match attempt() {
            Err(error) if leased_by_reader(&error) => {
                stored::defer_projection(&self.store, manifest, &pending.projection)?;
                #[cfg(test)]
                release_reader();
                attempt()
            }
            result => result,
        };
        match result {
            Ok(PublishOutcome::InputMutatedNotPublished) => return Ok(false),
            Ok(_) => {}
            Err(error) if leased_by_reader(&error) => {}
            Err(error) => return Err(error),
        }
        let Some(lease) =
            self.lookup_unit_lease(&inv, products, (manifest.k1, manifest.codegen_path))?
        else {
            return Ok(false);
        };
        if lease.gen_key() != manifest.generation_key()
            || lease.manifest().deterministic_outputs_digest()
                != manifest.deterministic_outputs_digest()
        {
            return Ok(false);
        }
        let stored = lease.manifest().artifacts.iter().any(|entry| {
            !entry.mandatory
                && !entry.optional_omitted
                && entry.logical_path == logical
                && entry.blob_digest == digest
        });
        if stored {
            stored::retire_projection(&self.store, manifest, identity)?;
        }
        if owner && let Some(product) = products.get_mut(&unit.unit_id) {
            product.lease = Some(lease);
        }
        Ok(stored)
    }

    pub(super) fn lookup_unit_lease(
        &self,
        inv: &Invocation<'_>,
        products: &Products,
        (k1, codegen_path): (SnapshotHash, CodegenPath),
    ) -> Result<Option<GenerationLease>> {
        let mandatory = if inv.executable {
            inv.dir.join("link")
        } else {
            inv.primary.clone()
        };
        let logical = remap_to_logical(&mandatory, self.root, self.options.build_dir());
        let kind = artifact_kind(&mandatory);
        let parents: Vec<_> = inv
            .unit
            .deps
            .iter()
            .filter(|id| !inv.unit.externs.iter().any(|e| e.unit_id == **id))
            .filter_map(|id| products[id].lease.as_ref())
            .collect();
        let required = [(kind, logical.as_str())];
        let request = GenerationRequest {
            k1,
            unit_id: inv.unit.unit_id,
            config_id: inv.unit.config_id,
            tool_version: TOOL,
            codegen_path,
            required_outputs: &required,
            predecessors: &parents,
        };
        let interfaces: BTreeMap<_, _> = products
            .values()
            .map(|p| (p.path.clone(), p.interface))
            .collect();
        let mut validation = Validation {
            root: self.root,
            target: self.options.build_dir(),
            final_target: &self.target,
            env: &inv.env,
            interfaces: &interfaces,
        };
        Ok(match self.lookup(inv, request, &mut validation)?.outcome {
            ReadOutcome::Stored(lease) => Some(lease),
            _ => None,
        })
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static ON_READER_CONTENTION: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn release_reader() {
    ON_READER_CONTENTION.with(|slot| {
        if let Some(release) = slot.borrow_mut().take() {
            release();
        }
    });
}

fn leased_by_reader(error: &CrabinaryError) -> bool {
    matches!(error, CrabinaryError::Io { source, .. } if source.kind() == std::io::ErrorKind::WouldBlock)
}

fn predecessors_intact(
    inv: &Invocation<'_>,
    products: &Products,
    manifest: &GenerationManifest,
) -> bool {
    let current: Vec<SnapshotHash> = inv
        .unit
        .deps
        .iter()
        .filter(|id| !inv.unit.externs.iter().any(|e| e.unit_id == **id))
        .filter_map(|id| products[id].lease.as_ref())
        .map(GenerationLease::gen_key)
        .collect();
    current == manifest.predecessor_generations
}

fn read_evidence(path: &Path, bytes: &mut [u8]) -> Option<()> {
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let mut file = File::options()
        .read(true)
        .custom_flags(flags.bits().cast_signed())
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || usize::try_from(meta.len()).ok()? != bytes.len() {
        return None;
    }
    file.read_exact(bytes).ok()
}

fn dependency_edges(unit: &PlannedUnit, products: &Products) -> Vec<u8> {
    let externs = unit
        .externs
        .iter()
        .map(|ext| (ext.unit_id, products[&ext.unit_id].interface));
    let parents = unit
        .deps
        .iter()
        .filter(|id| !unit.externs.iter().any(|ext| ext.unit_id == **id))
        .filter_map(|id| Some((*id, products[id].lease.as_ref()?.gen_key())));
    let mut edges = Vec::new();
    for (id, digest) in externs.chain(parents) {
        edges.extend_from_slice(id.0.as_bytes());
        edges.extend_from_slice(digest.as_bytes());
    }
    if !edges.is_empty() {
        edges.extend_from_slice(SnapshotHash::hash_bytes(&edges).as_bytes());
    }
    edges
}

fn changed_dependency(dir: &Path, current: &[u8]) -> Option<UnitId> {
    let mut prior = vec![0; current.len()];
    read_evidence(&dir.join("edges"), &mut prior)?;
    let (edges, checksum) = prior.split_at(prior.len() - 32);
    if checksum != SnapshotHash::hash_bytes(edges).as_bytes() {
        return None;
    }
    let mut first = None;
    for (old, new) in std::iter::zip(edges.as_chunks::<64>().0, current.as_chunks::<64>().0) {
        if old[..32] != new[..32] {
            return None;
        }
        if first.is_none() && old[32..] != new[32..] {
            first = Some(UnitId(SnapshotHash::from_bytes(new[..32].try_into().ok()?)));
        }
    }
    first
}

fn reference_request(
    mut request: GenerationRequest<'_>,
    reason: FallbackReason,
) -> GenerationRequest<'_> {
    let mut key = blake3::Hasher::new();
    key.update(b"crabinary-execution-fallback-v1")
        .update(request.k1.as_bytes())
        .update(&[reason.as_tag()]);
    request.k1 = SnapshotHash::from_bytes(*key.finalize().as_bytes());
    request.codegen_path = CodegenPath::Reference(reason);
    request
}

struct MissResult {
    cpu: Duration,
    messages: String,
    cutoff: bool,
    failed: bool,
    lease: Option<GenerationLease>,
    fallback: Option<FallbackReason>,
    forced: bool,
}

struct MissTask<'ctx, 'unit, 'build> {
    build: &'ctx Build<'build>,
    inv: &'ctx Invocation<'unit>,
    request: GenerationRequest<'ctx>,
    comparison: Option<ComparisonLease>,
    edges: Vec<u8>,
    native: Option<relink::NativeFingerprint>,
}

impl MissTask<'_, '_, '_> {
    fn run(
        mut self,
        validation: &mut Validation<'_>,
        messages: &mut impl std::io::Write,
    ) -> Result<MissResult> {
        let inv = self.inv;
        let prior = inv.dir.with_extension("prior");
        let evidence = self
            .comparison
            .as_ref()
            .map(|lease| stored::comparison(lease, inv.unit, &prior))
            .transpose()?
            .flatten();
        if inv.dir.exists() {
            fs::remove_dir_all(&inv.dir).map_err(io)?;
        }
        fs::create_dir_all(&inv.dir).map_err(io)?;
        let (result, cpu) = self.build.compile(inv, evidence)?;
        let mut outcome = MissResult {
            cpu,
            messages: result.stderr,
            cutoff: false,
            failed: !result.success,
            lease: None,
            fallback: None,
            forced: false,
        };
        if let CodegenPath::Reference(reason) = result.codegen_path {
            outcome.fallback = Some(reason);
        }
        if outcome.failed {
            return Ok(outcome);
        }
        let fallback_route = if result.codegen_path == self.request.codegen_path {
            None
        } else {
            let CodegenPath::Reference(reason) = result.codegen_path else {
                return Err(invalid("unexpected compiler route"));
            };
            if result.svh_repacked {
                return Err(invalid("repack evidence crossed compiler routes"));
            }
            self.request = reference_request(self.request, reason);
            Some(reason)
        };
        let interface = if result.svh_repacked {
            outcome.cutoff = true;
            fs::read(prior.join("interface")).map_err(io)?
        } else {
            digest(&inv.primary)?.as_bytes().to_vec()
        };
        drop(self.comparison.take());
        if prior.exists() {
            fs::remove_dir_all(&prior).map_err(io)?;
        }
        let mut files: Vec<_> = result
            .artifacts
            .iter()
            .filter(|e| e.mandatory && e.kind != ArtifactKind::Executable)
            .map(|e| (e.kind, PathBuf::from(&e.path)))
            .collect();
        for (name, data) in [
            ("interface", interface.as_slice()),
            ("diagnostics", outcome.messages.as_bytes()),
        ] {
            let path = inv.dir.join(name);
            fs::write(&path, data).map_err(io)?;
            files.push((ArtifactKind::Other, path));
        }
        if !self.edges.is_empty() {
            let path = inv.dir.join("edges");
            fs::write(&path, &self.edges).map_err(io)?;
            files.push((ArtifactKind::Other, path));
        }
        if inv.executable {
            relink::artifacts(&inv.dir, &mut files)?;
        } else if !inv.check && is_library_unit(inv.unit) {
            super::projection::library_objects(&mut files)?;
        }
        let publishable = match self.native {
            None => true,
            Some(relink::NativeFingerprint::Unprovable) => false,
            Some(relink::NativeFingerprint::Proven(expected)) => matches!(
                relink::native_fingerprint(&inv.args),
                Some(relink::NativeFingerprint::Proven(current)) if current == expected
            ),
        };
        if publishable && let Some(log) = validation.compiler_log(&result.read_log)? {
            if let Some(reason) = fallback_route {
                super::policy::atomic_save(&inv.dir.with_extension("route"), &[reason.as_tag()])?;
            }
            let summaries = (result.i09, result.i10);
            let omission = self.omission_entry(&summaries, &files)?;
            let input = PublicationInput {
                summaries: &summaries,
                files: &files,
                omission,
            };
            outcome.lease = self.publish(validation, log, input, messages)?;
        } else {
            outcome.forced = true;
        }
        Ok(outcome)
    }

    fn omission_entry(
        &self,
        summaries: &(I09Summary, I10Summary),
        files: &[(ArtifactKind, PathBuf)],
    ) -> Result<Option<StoredArtifactEntry>> {
        let mut identities = Vec::new();
        for (kind, path) in files {
            if *kind != ArtifactKind::Object {
                continue;
            }
            let bytes = fs::read(path).map_err(io)?;
            let logical = remap_to_logical(path, self.build.root, self.build.options.build_dir());
            identities.push(ObjectIdentity::new(logical, &bytes)?);
        }
        if identities.is_empty() {
            return Ok(None);
        }
        let key = ProjectionKey::new(
            TOOL,
            &self.build.trust,
            SymbolOwnership::from_i10(&summaries.1),
            identities,
        );
        Ok(Some(StoredArtifactEntry {
            kind: ArtifactKind::Other,
            logical_path: projection_logical(
                self.inv,
                self.build.root,
                self.build.options.build_dir(),
                &key.digest(),
            ),
            blob_digest: SnapshotHash::ZERO,
            byte_len: 0,
            mandatory: false,
            optional_omitted: true,
        }))
    }

    fn publish(
        &self,
        validation: &mut Validation<'_>,
        log: SealedReadLog,
        input: PublicationInput<'_>,
        messages: &mut impl std::io::Write,
    ) -> Result<Option<GenerationLease>> {
        let mut staged = self.build.store.begin_stage(self.request)?;
        let mut artifacts =
            Vec::with_capacity(input.files.len() + usize::from(input.omission.is_some()));
        for (kind, path) in input.files {
            let (blob_digest, byte_len) = staged.stage_artifact_file(*kind, path)?;
            artifacts.push(StoredArtifactEntry {
                kind: *kind,
                logical_path: remap_to_logical(
                    path,
                    self.build.root,
                    self.build.options.build_dir(),
                ),
                blob_digest,
                byte_len,
                mandatory: true,
                optional_omitted: false,
            });
        }
        if let Some(omission) = input.omission {
            artifacts.push(omission);
        }
        let manifest = GenerationManifest {
            format_version: MANIFEST_FORMAT_VERSION,
            tool_version: TOOL.to_owned(),
            k1: self.request.k1,
            unit_id: self.request.unit_id,
            config_id: self.request.config_id,
            codegen_path: self.request.codegen_path,
            read_log: log,
            i09: input.summaries.0,
            i10: input.summaries.1,
            predecessor_generations: self
                .request
                .predecessors
                .iter()
                .map(|lease| lease.gen_key())
                .collect(),
            artifacts,
            completion_ok: true,
        };
        let status = staged.commit_or_degrade(&manifest, true, || {
            Ok(matches!(
                validate_ordered(&manifest.read_log, validation),
                OrderedValidationOutcome::AllMatched { .. }
            ))
        });
        let contention = match status {
            Ok(CachePublishStatus::DegradedWarning { warning }) => {
                writeln!(messages, "crabinary: {warning}").map_err(io)?;
                return Ok(None);
            }
            Ok(CachePublishStatus::Cached(PublishOutcome::InputMutatedNotPublished)) => {
                return Err(invalid("inputs changed during publication"));
            }
            Ok(CachePublishStatus::Cached(_)) => None,
            Err(error) if leased_by_reader(&error) => Some(error),
            Err(error) => return Err(error),
        };
        let lease = self
            .build
            .store
            .lookup_k1(self.request, validation)?
            .outcome
            .into_stored()
            .filter(|lease| {
                lease.gen_key() == manifest.generation_key()
                    && lease.manifest().deterministic_outputs_digest()
                        == manifest.deterministic_outputs_digest()
            })
            .ok_or_else(|| contention.unwrap_or_else(|| invalid("published inputs changed")))?;
        validation.materialize(&lease)?;
        Ok(Some(lease))
    }
}

impl Invocation<'_> {
    fn emit(&self) -> &'static str {
        if self.check {
            "metadata"
        } else if self.primary.extension().is_some_and(|e| e == "rlib") {
            "link,metadata"
        } else {
            "link"
        }
    }
}

pub(super) fn allocated_bytes(
    dir: &Path,
    outputs: impl IntoIterator<Item = impl AsRef<Path>>,
) -> Result<u64> {
    let mut pending = vec![dir.to_owned()];
    pending.extend(outputs.into_iter().map(|path| path.as_ref().to_owned()));
    let mut seen = std::collections::HashSet::new();
    let mut bytes = 0_u64;
    while let Some(path) = pending.pop() {
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(io(error)),
        };
        if !seen.insert((meta.dev(), meta.ino())) {
            continue;
        }
        if meta.is_dir() {
            for entry in fs::read_dir(path).map_err(io)? {
                pending.push(entry.map_err(io)?.path());
            }
        } else if meta.is_file() {
            bytes = meta
                .blocks()
                .checked_mul(512)
                .and_then(|block_bytes| bytes.checked_add(block_bytes))
                .ok_or_else(|| invalid("allocated bytes overflow"))?;
        }
    }
    Ok(bytes)
}

fn cause_source(
    build: &Build<'_>,
    products: &Products,
    record: &WorkExplanationRecord,
) -> Option<UnitId> {
    let Some(key) = record.first_changed_input.as_deref() else {
        return match record.stage.as_str() {
            "object" | "semantic" => products.get(&record.unit_id)?.changed_dependency,
            _ => Some(record.unit_id),
        };
    };
    if !key.starts_with("$TARGET/") {
        return None;
    }
    let target = build.options.build_dir();
    let path = crate::cache::remap_from_logical(key, build.root, target);
    build.unit(record.unit_id).deps.iter().copied().find(|id| {
        let dep = build.unit(*id);
        products.get(id).is_some_and(|product| product.path == path)
            || (dep.kind == TargetKind::BuildScript
                && !dep.out_dir_rel.is_empty()
                && path.starts_with(target.join(&dep.out_dir_rel)))
    })
}

fn propagate_causes(build: &Build<'_>, products: &Products, records: &mut [WorkExplanationRecord]) {
    let mut causes = HashMap::<UnitId, &WorkExplanationRecord>::new();
    for record in records {
        if record.decision == ReuseDecision::CacheHit {
            continue;
        }
        if let Some(&cause) = cause_source(build, products, record).and_then(|id| causes.get(&id)) {
            let skip = usize::from(record.first_changed_input.is_some());
            record
                .first_changed_input
                .clone_from(&cause.first_changed_input);
            let repeated = usize::from(cause.unit_id == record.unit_id);
            let prefix = cause.change_path.len() - repeated;
            record
                .change_path
                .splice(..skip, cause.change_path[..prefix].iter().cloned());
        }
        if record.first_changed_input.is_some() {
            causes.insert(record.unit_id, record);
        }
    }
}

enum PermitSlot<'a> {
    Borrowed(&'a mut permit::PermitGuard),
    Owned(permit::PermitGuard),
}

impl PermitSlot<'_> {
    fn guard(&mut self) -> &mut permit::PermitGuard {
        match self {
            PermitSlot::Borrowed(permit) => permit,
            PermitSlot::Owned(permit) => permit,
        }
    }
}

fn schedule(
    build: &Build<'_>,
    report: &mut Report<'_>,
    outcome: &mut CliOutcome,
    admission: &mut permit::PermitGuard,
) -> Result<Products> {
    let mut products = Products::new();
    let mut pending: VecDeque<_> = build
        .plan
        .units
        .iter()
        .filter(|u| u.mode != UnitMode::DocTest)
        .collect();
    while !pending.is_empty() {
        build.check_cancelled()?;
        let mut batch = Vec::new();
        let mut extra = Vec::new();
        for _ in 0..pending.len() {
            let Some(unit) = pending.pop_front() else {
                break;
            };
            if !unit.deps.iter().all(|id| products.contains_key(id)) {
                pending.push_back(unit);
                continue;
            }
            if !batch.is_empty() {
                let Some(permit) = build.permits.try_acquire()? else {
                    pending.push_front(unit);
                    break;
                };
                extra.push(permit);
            }
            batch.push(unit);
        }
        if batch.is_empty() {
            return Err(invalid("unsatisfied build dependencies"));
        }
        let results = std::thread::scope(|scope| {
            let mut tasks = Vec::with_capacity(batch.len());
            let ready = &products;
            let mut permits: Vec<PermitSlot<'_>> = Vec::with_capacity(batch.len());
            permits.push(PermitSlot::Borrowed(&mut *admission));
            permits.extend(extra.into_iter().map(PermitSlot::Owned));
            for (unit, mut permit) in batch.iter().zip(permits) {
                tasks.push(scope.spawn(move || build.build_unit(unit, ready, permit.guard())));
            }
            tasks
                .into_iter()
                .map(|handle| {
                    handle
                        .join()
                        .map_err(|_| invalid("compilation thread failed"))?
                })
                .collect::<Vec<_>>()
        });
        let mut failed = false;
        let mut failure = None;
        for (unit, result) in batch.into_iter().zip(results) {
            let Some(mut product) = report.completed_product(result, &mut failure) else {
                continue;
            };
            report.append(build, unit, &product)?;
            product.compiler_output = String::new();
            product.messages = Vec::new();
            outcome.explanations.append(&mut product.records);
            failed |= product.failed;
            products.insert(unit.unit_id, product);
        }
        if let Some(error) = failure {
            return Err(error);
        }
        if failed {
            outcome.exit_code = 101;
            return Ok(products);
        }
    }
    build.check_cancelled()?;
    build.publish_pending(&mut products)?;
    build.policy.complete_build(build.policy.build_token())?;
    Ok(products)
}

#[cfg(test)]
pub(super) fn execute(
    request: &CliRequest,
    options: &Options<'_>,
    policy: AdmittedPolicy,
    messages: &mut Vec<u8>,
) -> Result<CliOutcome> {
    let mut output = String::new();
    execute_with_output(request, options, policy, None, messages, &mut output)
}

pub(super) fn execute_shared(
    request: &CliRequest,
    options: &Options<'_>,
    policy: AdmittedPolicy,
    (messages, diagnostics, machine): (&mut Vec<u8>, &mut String, &mut String),
) -> Result<CliOutcome> {
    let report = Report {
        messages,
        output: machine,
        audience: Audience::Shared(diagnostics),
    };
    execute_build(request, options, policy, None, report)
}

pub(super) fn execute_with_output(
    request: &CliRequest,
    options: &Options<'_>,
    policy: AdmittedPolicy,
    handoff: Option<permit::Handoff>,
    messages: &mut Vec<u8>,
    output: &mut String,
) -> Result<CliOutcome> {
    let audience = if is_json_format(options.format) {
        Audience::Cargo
    } else {
        Audience::Human
    };
    execute_build(
        request,
        options,
        policy,
        handoff,
        Report {
            messages,
            output,
            audience,
        },
    )
}

fn try_output_locks(roots: &[PathBuf]) -> Result<Option<Vec<File>>> {
    let mut locks = Vec::with_capacity(roots.len());
    for root in roots {
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(root.join(".crabinary.lock"))
            .map_err(io)?;
        match lock.try_lock() {
            Ok(()) => locks.push(lock),
            Err(std::fs::TryLockError::Error(error)) => return Err(io(error)),
            Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
        }
    }
    Ok(Some(locks))
}

fn output_roots(build: &Build<'_>) -> Result<Vec<PathBuf>> {
    let mut roots = Vec::with_capacity(2);
    for path in [build.target.as_path(), build.options.build_dir()] {
        fs::create_dir_all(path).map_err(io)?;
        roots.push(path.canonicalize().map_err(io)?);
    }
    roots.sort_unstable();
    roots.dedup();
    Ok(roots)
}

pub(super) fn try_build_locks(build: &Build<'_>) -> Result<Option<Vec<File>>> {
    try_output_locks(&output_roots(build)?)
}

fn admit_outputs(build: &Build<'_>) -> Result<(permit::PermitGuard, Vec<File>)> {
    let roots = output_roots(build)?;
    loop {
        let permit = build
            .permits
            .acquire_cancellable(|| build.options.cancelled())?;
        if let Some(locks) = try_output_locks(&roots)? {
            return Ok((permit, locks));
        }
        drop(permit);
        build.check_cancelled()?;
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn execute_build(
    request: &CliRequest,
    options: &Options<'_>,
    policy: AdmittedPolicy,
    handoff: Option<permit::Handoff>,
    mut report: Report<'_>,
) -> Result<CliOutcome> {
    static REQUEST: AtomicU64 = AtomicU64::new(1);
    let adapter = inputs::binary(true)?;
    let (plan, target, cfg, config_env) = options.plan(request, &adapter)?;
    let grant = request
        .trust
        .grant()
        .ok_or_else(|| invalid("untrusted workspace"))?;
    if plan.units.iter().any(|u| {
        matches!(u.kind, TargetKind::BuildScript) && !grant.allows_build_scripts()
            || u.kind == TargetKind::ProcMacro && !grant.allows_proc_macros()
    }) || !grant.allows_external_tools() && request.command != CliCommand::Check
    {
        return Err(CrabinaryError::TrustDenied {
            workspace: options.root.clone(),
            operation: "execute workspace code",
        });
    }
    let build = Build {
        root: &options.root,
        invocation_dir: request.workspace_root.clone(),
        target,
        plan,
        adapter,
        store: policy.store().clone(),
        jobs: options.jobs,
        permits: if matches!(report.audience, Audience::Shared(_)) {
            permit::PermitPool::unregistered()?
        } else {
            permit::PermitPool::host(options.jobs)?.with_handoff(handoff)
        },
        cfg,
        config_env,
        request_id: REQUEST.fetch_add(1, Ordering::Relaxed),
        options,
        trust: request.trust.clone(),
        policy,
    };
    let mut outcome = CliOutcome {
        exit_code: 0,
        explanations: Vec::new(),
    };
    let result = {
        let (mut admission, _locks) = admit_outputs(&build)?;
        let mut result = schedule(&build, &mut report, &mut outcome, &mut admission);
        if outcome.exit_code == 0 {
            result = result.and_then(|mut products| {
                test_runner::prepare(&build, &mut products).map(|()| products)
            });
        }
        result
    };
    if !matches!(report.audience, Audience::Human) {
        let success = result.is_ok() && outcome.exit_code == 0;
        push_json(
            report.output,
            &object([
                ("reason", "build-finished".into()),
                ("success", success.into()),
            ]),
        );
        if success && matches!(build.plan.command, PlanCommand::Run | PlanCommand::Test) {
            let mut stdout = std::io::stdout().lock();
            stdout.write_all(report.output.as_bytes()).map_err(io)?;
            stdout.flush().map_err(io)?;
            report.output.clear();
        }
    }
    let mut products = result?;
    if outcome.exit_code == 0 {
        for product in products.values_mut() {
            product.lease = None;
        }
        test_runner::finish(&build, &mut products, &mut outcome)?;
    }
    propagate_causes(&build, &products, &mut outcome.explanations);
    Ok(outcome)
}
