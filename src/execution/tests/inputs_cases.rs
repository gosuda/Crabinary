use super::*;
use crate::adapter::UnitId;
use crate::plan::TargetKind;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::Path;

#[test]
fn cargo_target_and_build_directories_both_supply_the_executable_with_target_first() -> Test {
    let p = Project::new()?;
    let target = p.0.join("shared-target");
    let build = p.0.join("split-build");
    for dir in [&target, &build] {
        fs::create_dir_all(dir.join("debug"))?;
        fs::write(dir.join("debug").join("crabinary"), b"")?;
    }
    let found = inputs::target_binary("crabinary", None, |key| match key {
        "CARGO_BUILD_TARGET_DIR" => Some(target.clone().into_os_string()),
        "CARGO_BUILD_BUILD_DIR" => Some(build.clone().into_os_string()),
        _ => None,
    });
    assert_eq!(found, Some(target.join("debug").join("crabinary")));
    Ok(())
}

#[test]
fn split_build_directory_supplies_the_executable_when_no_target_directory_is_set() -> Test {
    let p = Project::new()?;
    let build = p.0.join("split-build");
    fs::create_dir_all(build.join("release"))?;
    fs::write(build.join("release").join("crabinary-rustc-1-100"), b"")?;
    let found = inputs::target_binary("crabinary-rustc-1-100", None, |key| {
        (key == "CARGO_BUILD_BUILD_DIR").then(|| build.clone().into_os_string())
    });
    assert_eq!(
        found,
        Some(build.join("release").join("crabinary-rustc-1-100"))
    );
    Ok(())
}

#[test]
fn transport_only_environment_never_changes_the_saved_key() -> Test {
    let p = Project::new()?;
    let request = p.request(CliCommand::Check, &[]);
    let options = inputs::Options::parse(&request)?;
    let base = vec![(OsString::from("HOME"), OsString::from("/home/user"))];
    let mut with_transport = base.clone();
    with_transport.push((
        OsString::from("CRABINARY_LSP_TRUSTED_ROOT"),
        p.0.clone().into_os_string(),
    ));
    with_transport.push((OsString::from("PWD"), OsString::from("/elsewhere")));
    assert_eq!(
        options.key_in(&request, base.into_iter())?,
        options.key_in(&request, with_transport.into_iter())?
    );
    Ok(())
}

#[test]
fn build_relevant_environment_changes_the_saved_key() -> Test {
    let p = Project::new()?;
    let request = p.request(CliCommand::Check, &[]);
    let options = inputs::Options::parse(&request)?;
    let plain = vec![(OsString::from("HOME"), OsString::from("/home/user"))];
    let mut flagged = plain.clone();
    flagged.push((OsString::from("RUSTFLAGS"), OsString::from("-Dwarnings")));
    assert_ne!(
        options.key_in(&request, plain.into_iter())?,
        options.key_in(&request, flagged.into_iter())?
    );
    Ok(())
}

#[test]
fn child_env_cannot_mask_planner_flags_in_saved_checks() -> Test {
    let p = Project::new()?;
    fs::write(
        p.0.join("src/lib.rs"),
        "#[cfg(broken)] compile_error!(\"broken\");\n",
    )?;
    fs::create_dir_all(p.0.join(".cargo"))?;
    let request = p.request(CliCommand::Check, &[]);
    for (name, flags) in [
        ("RUSTFLAGS", "--cfg broken"),
        ("CARGO_ENCODED_RUSTFLAGS", "--cfg\x1fbroken"),
        ("CARGO_BUILD_RUSTFLAGS", "--cfg broken"),
        (
            "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS",
            "--cfg broken",
        ),
    ] {
        fs::write(
            p.0.join(".cargo/config.toml"),
            format!("[env]\n{name}={{value='',force=true}}\n"),
        )?;
        let options = inputs::Options::parse_with_env(&request, |_| None)?;
        let key = |value: &str| {
            options.key_in(
                &request,
                [(OsString::from(name), OsString::from(value))].into_iter(),
            )
        };
        assert_ne!(key("")?, key(flags)?, "{name}");
    }
    Ok(())
}

#[test]
fn child_rustflags_default_cannot_hide_planner_fallback_to_build_flags() -> Test {
    let p = Project::new()?;
    fs::write(
        p.0.join("src/lib.rs"),
        "#[cfg(broken)] compile_error!(\"broken\");\n",
    )?;
    fs::create_dir_all(p.0.join(".cargo"))?;
    fs::write(
        p.0.join(".cargo/config.toml"),
        "[build]\nrustflags=['--cfg','broken']\n[env]\nRUSTFLAGS=''\n",
    )?;
    let request = p.request(CliCommand::Check, &[]);
    let options = inputs::Options::parse_with_env(&request, |_| None)?;
    let absent = options.key_in(&request, std::iter::empty())?;
    let vars = [(OsString::from("RUSTFLAGS"), OsString::new())];
    let empty = options.key_in(&request, vars.into_iter())?;
    assert_ne!(absent.config_id, empty.config_id);
    Ok(())
}

#[test]
fn forced_child_env_cannot_mask_planner_codegen_policy() -> Test {
    let p = Project::new()?;
    fs::create_dir_all(p.0.join(".cargo"))?;
    fs::write(
        p.0.join(".cargo/config.toml"),
        "[env]\nCRABINARY_DEV_POLICY={value='1',force=true}\n\
         CRABINARY_PASS_MASK={value='ALL',force=true}\n",
    )?;
    let request = p.request(CliCommand::Check, &[]);
    let options = inputs::Options::parse_with_env(&request, |_| None)?;
    let key = |policy: &str, mask: &str| {
        let vars = [
            (
                OsString::from("CRABINARY_DEV_POLICY"),
                OsString::from(policy),
            ),
            (OsString::from("CRABINARY_PASS_MASK"), OsString::from(mask)),
        ];
        options.key_in(&request, vars.into_iter())
    };
    let enabled = key("1", "ALL")?;
    assert_ne!(enabled.config_id, key("0", "ALL")?.config_id);
    assert_ne!(enabled.config_id, key("1", "NONE")?.config_id);
    Ok(())
}

#[test]
fn saved_checks_bind_compiler_num_jobs_even_with_a_build_script() -> Test {
    let p = Project::new()?;
    fs::write(
        p.0.join("src/lib.rs"),
        "const _: [(); 1] = [(); env!(\"NUM_JOBS\").len()];\n",
    )?;
    let request = p.request(CliCommand::Check, &["-j1"]);
    let key = |value: &str| {
        inputs::Options::parse_with_env(&request, |_| None)?.key_in(
            &request,
            [(OsString::from("NUM_JOBS"), OsString::from(value))].into_iter(),
        )
    };
    assert_ne!(key("x")?, key("xx")?);
    fs::write(p.0.join("build.rs"), "fn main() {}\n")?;
    assert_ne!(key("x")?, key("xx")?);
    fs::create_dir_all(p.0.join(".cargo"))?;
    fs::write(
        p.0.join(".cargo/config.toml"),
        "[env]\nNUM_JOBS={value='x',force=true}\n",
    )?;
    assert_eq!(key("x")?, key("xx")?);
    Ok(())
}

#[test]
fn saved_key_tracks_effective_env_reads_but_not_job_or_terminal_controls() -> Test {
    let p = Project::new()?;
    fs::write(
        p.0.join("src/lib.rs"),
        "pub const MODE: &str = env!(\"APP_MODE\");\n",
    )?;
    let request = p.request(CliCommand::Check, &[]);
    let key = |mode: &str, jobs: &str, color: &str| {
        let vars = [
            (OsString::from("APP_MODE"), OsString::from(mode)),
            (OsString::from("CARGO_BUILD_JOBS"), OsString::from(jobs)),
            (OsString::from("CARGO_TERM_COLOR"), OsString::from(color)),
        ];
        inputs::Options::parse(&request)?.key_in(&request, vars.into_iter())
    };
    let plain = key("debug", "1", "never")?;
    assert_ne!(plain, key("release", "1", "never")?);
    assert_eq!(plain, key("debug", "2", "always")?);
    fs::create_dir_all(p.0.join(".cargo"))?;
    fs::write(
        p.0.join(".cargo/config.toml"),
        "[env]\nAPP_MODE = { value = \"fixed\", force = true }\n",
    )?;
    assert_eq!(key("debug", "1", "never")?, key("release", "1", "never")?);
    Ok(())
}

#[test]
fn script_free_saved_checks_bind_compiler_visible_terminal_values() -> Test {
    let p = Project::new()?;
    fs::write(
        p.0.join("src/lib.rs"),
        "const _: [(); 1] = [(); env!(\"TERM\").len()];\n",
    )?;
    let request = p.request(CliCommand::Check, &[]);
    let key = |term: &str| {
        inputs::Options::parse_with_env(&request, |_| None)?.key_in(
            &request,
            [(OsString::from("TERM"), OsString::from(term))].into_iter(),
        )
    };
    assert_ne!(key("x")?, key("xx")?);
    fs::create_dir_all(p.0.join(".cargo"))?;
    fs::write(
        p.0.join(".cargo/config.toml"),
        "[env]\nTERM={value='x',force=true}\n",
    )?;
    assert_eq!(key("x")?, key("xx")?);
    Ok(())
}

#[test]
fn saved_key_binds_presentation_inputs_when_compiler_macros_read_them() -> Test {
    let p = Project::new()?;
    let request = p.request(CliCommand::Check, &[]);
    let source = p.0.join("src/lib.rs");
    for (name, expression) in [
        ("NO_COLOR", r#"option_env!("NO_COLOR")"#),
        ("PWD", r#"option_env!(concat!("P", "WD"))"#),
        ("CARGO_BUILD_JOBS", r#"option_env!("CARGO_BUILD_JOBS")"#),
        ("CARGO_TERM_COLOR", r#"option_env!("CARGO_TERM_COLOR")"#),
    ] {
        fs::write(&source, format!("const _: Option<&str> = {expression};"))?;
        let options = inputs::Options::parse_with_env(&request, |_| None)?;
        let with_value = [(OsString::from(name), OsString::from("1"))];
        assert_ne!(
            options.key_in(&request, std::iter::empty())?,
            options.key_in(&request, with_value.into_iter())?,
            "{name}"
        );
    }
    Ok(())
}

#[test]
fn script_keys_bind_effective_num_jobs_and_inherited_terminal() -> Test {
    let p = Project::new()?;
    fs::write(
        p.0.join("build.rs"),
        "fn main() { assert_ne!(std::env::var(\"NUM_JOBS\").as_deref(), Ok(\"2\")); \
         assert_ne!(std::env::var(\"TERM\").as_deref(), Ok(\"dumb\")); }\n",
    )?;
    let key = |jobs: &str, term: &str| {
        let request = p.request(CliCommand::Check, &[jobs]);
        inputs::Options::parse(&request)?.key_in(
            &request,
            [(OsString::from("TERM"), OsString::from(term))].into_iter(),
        )
    };
    let one = key("-j1", "xterm")?;
    assert_ne!(one, key("-j1", "dumb")?);
    assert_eq!(one, key("--jobs=1", "xterm")?);
    assert_eq!(
        one == key("-j2", "xterm")?,
        std::thread::available_parallelism()?.get() == 1
    );
    Ok(())
}

#[test]
fn saved_key_tracks_external_cargo_home_and_included_flags() -> Test {
    let p = Project::new()?;
    let home = Scratch::new()?;
    fs::create_dir_all(&home.0)?;
    fs::write(
        p.0.join("src/lib.rs"),
        "#[cfg(broken)] compile_error!(\"broken\");\n",
    )?;
    let request = p.request(CliCommand::Check, &[]);
    let key = || {
        inputs::Options::parse_with_env(&request, |name| {
            (name == "CARGO_HOME").then(|| home.0.clone().into_os_string())
        })?
        .key_in(&request, std::iter::empty())
    };
    let original = key()?;
    fs::write(
        home.0.join("config.toml"),
        "[build]\nrustflags=['--cfg','broken']\n",
    )?;
    assert_ne!(key()?, original);
    fs::write(home.0.join("config.toml"), "include=['flags.toml']\n")?;
    let flags = home.0.join("flags.toml");
    fs::write(&flags, "[build]\nrustflags=['--cfg','broken']\n")?;
    let broken = key()?;
    fs::write(flags, "[build]\nrustflags=['--cfg','fixed']\n")?;
    assert_ne!(key()?, broken);
    Ok(())
}

#[test]
fn execution_controls_do_not_split_the_saved_configuration() -> Test {
    let p = Project::new()?;
    let request = p.request(CliCommand::Check, &[]);
    let options = inputs::Options::parse(&request)?;
    let base = options.key_in(&request, std::iter::empty())?;
    for (name, value) in [
        ("CRABINARY_STORAGE_POLICY", "173"),
        ("CRABINARY_OBSERVE_FILE", "/tmp/observer"),
    ] {
        let environment = [(OsString::from(name), OsString::from(value))];
        assert_eq!(base, options.key_in(&request, environment.into_iter())?);
    }
    Ok(())
}

#[test]
fn cargo_jobs_limit_is_validated_only_when_not_overridden_by_cli() -> Test {
    let p = Project::new()?;
    let request = p.request(CliCommand::Check, &[]);
    let explicit = p.request(CliCommand::Check, &["-j1"]);
    let jobs = |request: &CliRequest, raw: &str| {
        inputs::Options::parse_with_env(request, |name| {
            (name == "CARGO_BUILD_JOBS").then(|| OsString::from(raw))
        })
        .map(|options| options.jobs)
    };
    assert_eq!(jobs(&request, "1")?, 1);
    for raw in ["0", "", "many"] {
        assert!(matches!(
            jobs(&request, raw),
            Err(CrabinaryError::InvalidInput { .. })
        ));
        assert_eq!(jobs(&explicit, raw)?, 1);
    }
    let vars = [(OsString::from("CARGO_BUILD_JOBS"), OsString::from("1"))];
    inputs::EnvVars::from_vars(vars.into_iter())?;
    Ok(())
}

#[test]
fn member_jobs_override_includes_and_workspace_until_environment_or_cli_wins() -> Test {
    let p = Project::new()?;
    let root = p.0.canonicalize()?;
    let member = root.join("child");
    write_package(&member, "child")?;
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers=['child']\nresolver='3'\n",
    )?;
    fs::create_dir_all(root.join(".cargo"))?;
    fs::write(root.join(".cargo/config.toml"), "[build]\njobs=1\n")?;
    let config = member.join(".cargo/config.toml");
    fs::create_dir_all(member.join(".cargo"))?;
    fs::write(member.join(".cargo/jobs.toml"), "[build]\njobs=3\n")?;
    let jobs = |args: &[&str], env: Option<&str>| {
        let mut request = p.request(CliCommand::Check, args);
        request.workspace_root.clone_from(&member);
        inputs::Options::parse_with_env(&request, |name| {
            env.filter(|_| name == "CARGO_BUILD_JOBS")
                .map(OsString::from)
        })
        .map(|options| options.jobs)
    };
    let cpus = std::thread::available_parallelism()?.get();
    assert_eq!(jobs(&[], None)?, 1);
    fs::write(&config, "include=['jobs.toml']\n")?;
    assert_eq!(jobs(&[], None)?, 3.min(cpus));
    fs::write(&config, "include=['jobs.toml']\n[build]\njobs=2\n")?;
    assert_eq!(jobs(&[], None)?, 2.min(cpus));
    assert_eq!(jobs(&[], Some("1"))?, 1);
    assert_eq!(jobs(&["-j2"], Some("1"))?, 2.min(cpus));
    fs::write(&config, "[build]\njobs=0\n")?;
    assert!(matches!(
        jobs(&[], None),
        Err(CrabinaryError::InvalidInput { .. })
    ));
    assert_eq!(jobs(&[], Some("1"))?, 1);
    assert_eq!(jobs(&["-j1"], None)?, 1);
    Ok(())
}

#[test]
fn inline_and_separate_flag_values_parse_identically() -> Test {
    let p = Project::new()?;
    let separate = p.request(CliCommand::Check, &["-j", "1", "--message-format", "json"]);
    let inline = p.request(CliCommand::Check, &["-j1", "--message-format=json"]);
    let a = inputs::Options::parse(&separate)?;
    let b = inputs::Options::parse(&inline)?;
    assert_eq!((a.jobs, a.format), (1, "json"));
    assert_eq!((b.jobs, b.format), (1, "json"));
    Ok(())
}

#[test]
fn unsupported_message_format_is_rejected_before_planning() -> Test {
    let p = Project::new()?;
    let request = p.request(CliCommand::Check, &["--message-format=xml"]);
    assert!(inputs::Options::parse(&request).is_err());
    Ok(())
}

fn plan_for(
    p: &Project,
    adapter: &Path,
    args: &[&str],
) -> std::result::Result<crate::plan::BuildPlan, CrabinaryError> {
    let mut request_args = vec!["--offline".to_owned(), "--target-dir=target".to_owned()];
    request_args.extend(args.iter().map(|arg| (*arg).to_owned()));
    let request = CliRequest {
        command: CliCommand::Check,
        workspace_root: p.0.clone(),
        args: request_args,
        trust: WorkspaceTrust::Trusted(TrustGrant::full(p.0.clone())),
    };
    let options = inputs::Options::parse(&request)?;
    Ok(options.plan(&request, adapter)?.0)
}

fn root_targets(
    plan: &crate::plan::BuildPlan,
) -> std::result::Result<BTreeSet<(String, TargetKind)>, CrabinaryError> {
    plan.roots
        .iter()
        .map(|id| {
            let unit = plan
                .units
                .iter()
                .find(|unit| unit.unit_id == *id)
                .ok_or_else(|| CrabinaryError::InvalidInput {
                    context: "test",
                    detail: "planned root missing from units".into(),
                })?;
            Ok((unit.target_name.clone(), unit.kind))
        })
        .collect()
}

fn target_set(items: &[(&str, TargetKind)]) -> BTreeSet<(String, TargetKind)> {
    items
        .iter()
        .map(|(name, kind)| ((*name).to_owned(), *kind))
        .collect()
}

#[test]
fn cli_check_and_editor_save_share_the_saved_work_key() -> Test {
    let p = Project::new()?;
    let root = p.0.canonicalize()?;
    let trust = WorkspaceTrust::Trusted(TrustGrant::full(root.clone()));
    let cli = CliRequest {
        command: CliCommand::Check,
        workspace_root: root.clone(),
        args: vec![
            "--color=always".into(),
            "--message-format=json".into(),
            "-j".into(),
            "2".into(),
            "--verbose".into(),
            "-q".into(),
        ],
        trust: trust.clone(),
    };
    let editor_save = CliRequest {
        command: CliCommand::Check,
        workspace_root: root.clone(),
        args: Vec::new(),
        trust,
    };
    let environment = vec![(OsString::from("HOME"), OsString::from("/home/user"))];
    let mut transport = environment.clone();
    transport.push((OsString::from("PWD"), OsString::from("/elsewhere")));
    transport.push((
        OsString::from("CRABINARY_LSP_TRUSTED_ROOT"),
        root.clone().into_os_string(),
    ));
    transport.push((OsString::from("NO_COLOR"), OsString::from("1")));
    let cli_options = inputs::Options::parse(&cli)?;
    let save_options = inputs::Options::parse(&editor_save)?;
    let save_key = save_options.key_in(&editor_save, environment.iter().cloned())?;
    assert_eq!(
        cli_options.key_in(&cli, environment.iter().cloned())?,
        save_key
    );
    assert_eq!(
        save_options.key_in(&editor_save, transport.iter().cloned())?,
        save_key
    );
    let (cli_root, cli_key) = inputs::coordinator_target(&cli)?;
    let (save_root, save_target_key) = inputs::coordinator_target(&editor_save)?;
    assert_eq!(cli_root, root);
    assert_eq!(save_root, root);
    assert_eq!(cli_key, save_target_key);
    Ok(())
}

#[test]
fn nested_workspace_member_resolves_to_owning_workspace_root() -> Test {
    let p = Project::new()?;
    let root = p.0.canonicalize()?;
    let member = root.join("crates").join("member");
    fs::create_dir_all(member.join("src"))?;
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/member\"]\nresolver = \"3\"\n",
    )?;
    fs::write(
        member.join("Cargo.toml"),
        "[package]\nname = \"member\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )?;
    fs::write(member.join("src/lib.rs"), "pub fn value() -> i32 { 1 }\n")?;
    fs::write(
        root.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = \"member\"\nversion = \"0.1.0\"\n",
    )?;
    let by_directory = CliRequest {
        command: CliCommand::Check,
        workspace_root: member.clone(),
        args: vec!["--target-dir=target".into()],
        trust: WorkspaceTrust::Trusted(TrustGrant::full(root.clone())),
    };
    let by_manifest = CliRequest {
        command: CliCommand::Check,
        workspace_root: root.clone(),
        args: vec!["--manifest-path=crates/member/Cargo.toml".into()],
        trust: WorkspaceTrust::Trusted(TrustGrant::full(root.clone())),
    };
    for request in [by_directory, by_manifest] {
        let options = inputs::Options::parse(&request)?;
        assert_eq!(options.root.canonicalize()?, root);
        let (resolved, _) = inputs::coordinator_target(&request)?;
        assert_eq!(resolved.canonicalize()?, root);
    }
    Ok(())
}

#[test]
fn saved_key_distinguishes_root_from_member_and_agrees_on_manifest_spelling() -> Test {
    let p = Project::new()?;
    let root = p.0.canonicalize()?;
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\n[workspace]\nmembers=['child']\n",
    )?;
    write_package(&root.join("child"), "child")?;
    let mut at_root = p.request(CliCommand::Check, &[]);
    at_root.args.clear();
    let mut nested = at_root.clone();
    nested.workspace_root = root.join("child");
    let mut explicit = at_root.clone();
    explicit
        .args
        .push("--manifest-path=child/Cargo.toml".into());
    let member_key = inputs::coordinator_target(&nested)?;
    let root_key = inputs::coordinator_target(&at_root)?;
    assert_ne!(member_key, root_key);
    assert_ne!(
        member_key.1.requested_outputs_hash,
        root_key.1.requested_outputs_hash
    );
    at_root.args.push("--workspace".into());
    assert_ne!(
        root_key.1.requested_outputs_hash,
        inputs::coordinator_target(&at_root)?
            .1
            .requested_outputs_hash
    );
    assert_eq!(member_key, inputs::coordinator_target(&explicit)?);
    Ok(())
}

#[test]
fn member_relative_output_directories_do_not_change_saved_inputs() -> Test {
    let p = Project::new()?;
    let member = p.0.join("child");
    write_package(&member, "child")?;
    fs::write(
        p.0.join("Cargo.toml"),
        "[workspace]\nmembers=['child']\nresolver='3'\n",
    )?;
    fs::create_dir_all(member.join(".cargo"))?;
    fs::write(
        member.join(".cargo/config.toml"),
        "[build]\ntarget-dir='local'\nbuild-dir='../intermediate'\n",
    )?;
    let mut request = p.request(CliCommand::Check, &[]);
    request.args = vec!["--target-dir".into(), "../target".into()];
    request.workspace_root = member.clone();
    let key = || {
        inputs::Options::parse_with_env(&request, |_| None)?.key_in(&request, std::iter::empty())
    };
    let before = key()?;
    for name in ["target", "intermediate"] {
        let dir = p.0.join(name).join("debug");
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("artifact"), "generated")?;
    }
    assert_eq!(before, key()?);
    fs::create_dir_all(member.join("local"))?;
    fs::write(member.join("local/input"), "source")?;
    assert_ne!(before, key()?);
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn run_uses_the_unix_linker_unless_the_exact_target_overrides_it() -> Test {
    use std::os::unix::fs::PermissionsExt;

    let p = Project::new()?;
    let store = Scratch::new()?;
    fs::write(
        p.0.join("src/main.rs"),
        "fn main() { std::process::exit(37); }",
    )?;
    let linker = p.0.join("link.sh");
    fs::write(&linker, "#!/bin/sh\n: > \"$0.used\"\nexec cc \"$@\"\n")?;
    fs::set_permissions(&linker, fs::Permissions::from_mode(0o700))?;
    fs::create_dir_all(p.0.join(".cargo"))?;
    let config = p.0.join(".cargo/config.toml");
    let unix = "[target.'cfg(unix)']\nlinker = '/bin/false'\n";
    let args = ["run", "--offline", "--locked", "--target-dir=target"];
    let run = || run_fixture_cli(&p.0, &store.0, &args);
    fs::write(&config, unix)?;
    let failed = run()?;
    assert_eq!(failed.status.code(), Some(101), "{failed:?}");
    assert!(!p.0.join("target/debug/probe").exists());

    fs::write(
        config,
        format!("{unix}[target.x86_64-unknown-linux-gnu]\nlinker = './link.sh'\n"),
    )?;
    let outcome = run()?;
    assert_eq!(outcome.status.code(), Some(37), "{outcome:?}");
    assert!(p.0.join("link.sh.used").is_file());
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn build_script_sees_configured_linker_as_rustc_linker_not_encoded_flags() -> Test {
    let p = Project::new()?;
    let store = Scratch::new()?;
    fs::write(p.0.join("src/lib.rs"), "pub fn value() {}\n")?;
    fs::write(
        p.0.join("build.rs"),
        "fn main() { assert!(std::env::var_os(\"CARGO_ENCODED_RUSTFLAGS\").is_none_or(|value| value.is_empty())); assert_eq!(std::env::var(\"RUSTC_LINKER\").unwrap(), \"cc\"); }\n",
    )?;
    fs::create_dir_all(p.0.join(".cargo"))?;
    fs::write(
        p.0.join(".cargo/config.toml"),
        "[target.'cfg(unix)']\nlinker='cc'\n",
    )?;
    let args = ["build", "--offline", "--locked"];
    let outcome = run_fixture_cli(&p.0, &store.0, &args)?;
    assert!(
        outcome.status.success(),
        "{}",
        String::from_utf8_lossy(&outcome.stderr)
    );
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn conditional_linker_conflict_waits_for_effective_cfg_from_rustflags() -> Test {
    let p = Project::new()?;
    let store = Scratch::new()?;
    fs::write(p.0.join("src/main.rs"), "fn main() {}\n")?;
    fs::create_dir_all(p.0.join(".cargo"))?;
    fs::write(
        p.0.join(".cargo/config.toml"),
        "[target.'cfg(unix)']\nlinker='cc'\n[target.'cfg(not(custom_link))']\nlinker='/bin/false'\n",
    )?;
    let cli = cli_binary()?;
    let output = fixture_command(&cli, &p.0)
        .env("CRABINARY_BIN", &cli)
        .env("CRABINARY_ADAPTER_BIN", adapter_binary()?)
        .env("CRABINARY_STORE_DIR", &store.0)
        .env("RUSTFLAGS", "--cfg custom_link")
        .args(["build", "--offline", "--locked"])
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn configured_linker_reaches_build_script_run_without_compile_time_env() -> Test {
    let p = Project::new()?;
    let store = Scratch::new()?;
    fs::write(p.0.join("src/lib.rs"), "pub fn value() {}\n")?;
    fs::write(
        p.0.join("build.rs"),
        "const LINKER_AT_COMPILE_TIME: Option<&str> = option_env!(\"RUSTC_LINKER\");\n\
         fn main() { assert!(LINKER_AT_COMPILE_TIME.is_none()); assert_eq!(std::env::var(\"RUSTC_LINKER\").unwrap(), \"cc\"); }\n",
    )?;
    fs::create_dir_all(p.0.join(".cargo"))?;
    fs::write(
        p.0.join(".cargo/config.toml"),
        "[target.'cfg(unix)']\nlinker='cc'\n",
    )?;
    let cli = cli_binary()?;
    let output = fixture_command(&cli, &p.0)
        .env("CRABINARY_BIN", &cli)
        .env("CRABINARY_ADAPTER_BIN", adapter_binary()?)
        .env("CRABINARY_STORE_DIR", &store.0)
        .env_remove("RUSTC_LINKER")
        .args(["build", "--offline", "--locked"])
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn build_rustflags_seed_cfg_before_conditional_linker_selection() -> Test {
    let p = Project::new()?;
    let store = Scratch::new()?;
    fs::write(p.0.join("src/main.rs"), "fn main() {}\n")?;
    fs::create_dir_all(p.0.join(".cargo"))?;
    fs::write(
        p.0.join(".cargo/config.toml"),
        "[build]\nrustflags=['--cfg=fast']\n\
         [target.'cfg(not(fast))']\nrustflags=['--cfg=portable']\n\
         [target.'cfg(unix)']\nlinker='cc'\n\
         [target.'cfg(not(portable))']\nlinker='/bin/false'\n",
    )?;
    let cli = cli_binary()?;
    let output = fixture_command(&cli, &p.0)
        .env("CRABINARY_BIN", &cli)
        .env("CRABINARY_ADAPTER_BIN", adapter_binary()?)
        .env("CRABINARY_STORE_DIR", &store.0)
        .env_remove("RUSTC_LINKER")
        .args(["build", "--offline", "--locked"])
        .output()?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!output.status.success(), "{text}");
    assert!(
        text.contains("both cfg(") && text.contains("match x86_64-unknown-linux-gnu"),
        "{text}"
    );
    Ok(())
}

#[test]
fn member_invocation_uses_local_cfg_flags_and_relative_output_directories() -> Test {
    let p = Project::new()?;
    let member = p.0.join("child");
    write_package(&member, "child")?;
    fs::write(
        p.0.join("Cargo.toml"),
        "[workspace]\nmembers=['child']\nresolver='3'\n",
    )?;
    fs::write(
        p.0.join("Cargo.lock"),
        "version=4\n[[package]]\nname='child'\nversion='0.1.0'\n",
    )?;
    fs::create_dir_all(member.join(".cargo"))?;
    fs::write(
        member.join(".cargo/config.toml"),
        "[target.'cfg(unix)']\nrustflags=['--cfg','marker']\n",
    )?;
    fs::write(
        member.join("build.rs"),
        "fn main() { assert!(std::env::var_os(\"CARGO_CFG_MARKER\").is_some()); }\n",
    )?;
    fs::write(
        member.join("src/lib.rs"),
        "#[cfg(not(marker))] compile_error!(\"missing marker\");\n",
    )?;
    let cli = cli_binary()?;
    let store = Scratch::new()?;
    let output = fixture_command(&cli, &member)
        .env("CRABINARY_BIN", &cli)
        .env("CRABINARY_ADAPTER_BIN", adapter_binary()?)
        .env("CRABINARY_STORE_DIR", &store.0)
        .env("CARGO_TARGET_DIR", "out")
        .env("CARGO_BUILD_BUILD_DIR", "intermediate")
        .args(["build", "--offline", "--locked"])
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(member.join("out/debug/libchild.rlib").is_file());
    assert!(member.join("intermediate/debug/build").is_dir());
    assert!(!p.0.join("out").exists());
    assert!(!p.0.join("intermediate").exists());
    Ok(())
}

#[test]
fn sibling_path_libraries_are_planned_and_snapshotted_but_not_selected() -> Test {
    let parent = Scratch::new()?;
    let app = parent.0.join("app");
    let helper = parent.0.join("helper");
    write_package(&app, "app")?;
    write_package(&helper, "helper")?;
    write_package(&parent.0.join("seed"), "seed")?;
    fs::write(
        app.join("Cargo.toml"),
        "[package]\nname='app'\nversion='0.1.0'\nedition='2024'\n\
         [dependencies]\nhelper={path='../helper'}\n",
    )?;
    fs::write(
        helper.join("Cargo.toml"),
        "[package]\nname='helper'\nversion='0.1.0'\nedition='2024'\n\
         [dependencies]\nseed={path='../seed'}\n",
    )?;
    fs::write(
        app.join("Cargo.lock"),
        "version=4\n[[package]]\nname='app'\nversion='0.1.0'\ndependencies=['helper']\n\
         [[package]]\nname='helper'\nversion='0.1.0'\ndependencies=['seed']\n\
         [[package]]\nname='seed'\nversion='0.1.0'\n",
    )?;
    let request = CliRequest {
        command: CliCommand::Check,
        workspace_root: app.clone(),
        args: vec!["--offline".into(), "--workspace".into()],
        trust: WorkspaceTrust::Trusted(TrustGrant::full(app)),
    };
    let before = coordinator_key(&request)?;
    let options = inputs::Options::parse(&request)?;
    let (plan, _, _, _) = options.plan(&request, &adapter_binary()?)?;
    assert_eq!(
        root_targets(&plan)?,
        target_set(&[("app", TargetKind::Lib)])
    );
    for name in ["helper", "seed"] {
        assert!(plan.units.iter().any(|unit| unit.package_name == name));
    }
    fs::write(parent.0.join("unrelated"), "unobserved")?;
    assert_eq!(before, coordinator_key(&request)?);
    fs::write(parent.0.join("seed/src/lib.rs"), "pub fn changed() {}\n")?;
    assert_ne!(before.snapshot, coordinator_key(&request)?.snapshot);
    fs::write(helper.join("build.rs"), "fn main() {}\n")?;
    assert!(matches!(
        options.plan(&request, &adapter_binary()?),
        Err(CrabinaryError::TrustDenied { .. })
    ));
    assert!(matches!(
        coordinator_key(&request),
        Err(CrabinaryError::TrustDenied { .. })
    ));
    fs::remove_file(helper.join("build.rs"))?;
    fs::write(
        helper.join("Cargo.toml"),
        "[package]\nname='helper'\nversion='0.1.0'\n[lib]\nproc-macro=true\n",
    )?;
    assert!(matches!(
        coordinator_key(&request),
        Err(CrabinaryError::TrustDenied { .. })
    ));
    Ok(())
}

#[test]
fn workspace_filter_includes_both_root_package_and_child() -> Test {
    let p = Project::new()?;
    fs::write(
        p.0.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[workspace]\nmembers=['child']\n",
    )?;
    fs::write(p.0.join("src/lib.rs"), "pub fn root() {}\n")?;
    write_package(&p.0.join("child"), "child")?;
    fs::write(
        p.0.join("Cargo.lock"),
        "version=4\n[[package]]\nname='probe'\nversion='0.1.0'\n\
         [[package]]\nname='child'\nversion='0.1.0'\n",
    )?;
    let adapter = adapter_binary()?;
    let all = plan_for(&p, &adapter, &["--workspace"])?;
    assert_eq!(
        root_targets(&all)?,
        target_set(&[("probe", TargetKind::Lib), ("child", TargetKind::Lib)])
    );
    let child = plan_for(&p, &adapter, &["-p", "child"])?;
    assert_eq!(
        root_targets(&child)?,
        target_set(&[("child", TargetKind::Lib)])
    );
    Ok(())
}

#[test]
fn only_an_actual_workspace_selects_path_dependency_tests() -> Test {
    let p = Project::new()?;
    write_package(&p.0.join("helper"), "helper")?;
    fs::write(
        p.0.join("helper/src/lib.rs"),
        "pub fn value() {} #[test] fn helper_only() { panic!() }\n",
    )?;
    fs::write(p.0.join("src/lib.rs"), "pub fn run() { helper::value() }\n")?;
    fs::write(
        p.0.join("Cargo.lock"),
        "version=4\n[[package]]\nname='app'\nversion='0.1.0'\ndependencies=['helper']\n\
         [[package]]\nname='helper'\nversion='0.1.0'\n",
    )?;
    let adapter = adapter_binary()?;
    let request = p.request(CliCommand::Test, &["--offline", "--workspace", "--lib"]);
    for (workspace, expected) in [
        ("", &["app"][..]),
        ("[workspace]\n", &["app", "helper"][..]),
    ] {
        fs::write(
            p.0.join("Cargo.toml"),
            format!(
                "[package]\nname='app'\nversion='0.1.0'\nedition='2024'\n\
                 [dependencies]\nhelper={{path='helper'}}\n{workspace}"
            ),
        )?;
        let (plan, _, _, _) = inputs::Options::parse(&request)?.plan(&request, &adapter)?;
        let tests: BTreeSet<_> = plan
            .units
            .iter()
            .filter(|unit| unit.is_test && plan.roots.contains(&unit.unit_id))
            .map(|unit| unit.package_name.as_str())
            .collect();
        assert_eq!(tests, expected.iter().copied().collect());
        assert!(
            plan.units
                .iter()
                .any(|unit| unit.package_name == "helper" && !unit.is_test)
        );
    }
    Ok(())
}

#[test]
fn excluded_path_dependencies_are_built_but_never_selected_for_tests() -> Test {
    let p = Project::new()?;
    fs::write(
        p.0.join("Cargo.toml"),
        "[workspace]\nmembers=['orchard','grove']\ndefault-members=['orchard']\n\
         exclude=['vendor']\nresolver='3'\n",
    )?;
    write_package(&p.0.join("grove"), "grove")?;
    write_package(&p.0.join("vendor/seed"), "seed")?;
    fs::create_dir_all(p.0.join("orchard/src"))?;
    fs::write(
        p.0.join("orchard/src/lib.rs"),
        "pub fn value() -> i32 { ink::value() }\n",
    )?;
    fs::create_dir_all(p.0.join("vendor/kit/src"))?;
    fs::write(
        p.0.join("vendor/kit/src/lib.rs"),
        "pub fn value() -> i32 { seed::value() }\n",
    )?;
    fs::write(
        p.0.join("orchard/Cargo.toml"),
        "[package]\nname='orchard'\nversion='0.1.0'\nedition='2024'\n\
         [dependencies]\nink={package='format-kit',path='../vendor/kit'}\n",
    )?;
    fs::write(
        p.0.join("vendor/kit/Cargo.toml"),
        "[package]\nname='format-kit'\nversion='0.1.0'\nedition='2024'\n\
         [dependencies]\nseed={path='../seed'}\n",
    )?;
    fs::create_dir_all(p.0.join("tools/unrelated"))?;
    fs::write(p.0.join("tools/unrelated/Cargo.toml"), "[workspace]\n")?;
    fs::write(
        p.0.join("Cargo.lock"),
        "version=4\n[[package]]\nname='orchard'\nversion='0.1.0'\ndependencies=['format-kit']\n\
         [[package]]\nname='grove'\nversion='0.1.0'\n\
         [[package]]\nname='format-kit'\nversion='0.1.0'\ndependencies=['seed']\n\
         [[package]]\nname='seed'\nversion='0.1.0'\n",
    )?;
    let adapter = adapter_binary()?;
    for (args, expected) in [
        (&["--offline", "--lib"][..], &["orchard"][..]),
        (
            &["--offline", "--lib", "--workspace"][..],
            &["grove", "orchard"][..],
        ),
        (&["--offline", "--lib", "-p", "grove"][..], &["grove"][..]),
    ] {
        let request = p.request(CliCommand::Test, args);
        let options = inputs::Options::parse(&request)?;
        let (plan, _, _, _) = options.plan(&request, &adapter)?;
        let roots: BTreeSet<_> = plan
            .units
            .iter()
            .filter(|unit| plan.roots.contains(&unit.unit_id))
            .map(|unit| unit.package_name.as_str())
            .collect();
        assert_eq!(roots, expected.iter().copied().collect());
        for name in ["format-kit", "seed"] {
            let mut found = false;
            for unit in plan.units.iter().filter(|unit| unit.package_name == name) {
                assert!(!unit.is_test, "{name} must only be a dependency");
                found = true;
            }
            assert_eq!(found, expected.contains(&"orchard"), "{name}");
        }
    }
    Ok(())
}

#[test]
fn root_package_inherits_only_referenced_excluded_paths() -> Test {
    let p = Project::new()?;
    fs::write(
        p.0.join("Cargo.toml"),
        "[package]\nname='reader'\nversion='0.1.0'\nedition='2024'\n\
         [workspace]\nexclude=['format-kit','tools']\n\
         [workspace.dependencies]\nink={package='format-kit',path='format-kit'}\n\
         unused={path='tools/unused'}\n[dependencies]\nink.workspace=true\n",
    )?;
    fs::write(
        p.0.join("src/lib.rs"),
        "pub fn value() -> i32 { ink::value() }\n",
    )?;
    write_package(&p.0.join("format-kit"), "format-kit")?;
    write_package(&p.0.join("tools/unused"), "unused")?;
    fs::write(
        p.0.join("Cargo.lock"),
        "version=4\n[[package]]\nname='reader'\nversion='0.1.0'\ndependencies=['format-kit']\n\
         [[package]]\nname='format-kit'\nversion='0.1.0'\n",
    )?;
    let adapter = adapter_binary()?;
    let plan = plan_for(&p, &adapter, &["--workspace"])?;
    assert_eq!(
        root_targets(&plan)?,
        target_set(&[("reader", TargetKind::Lib)])
    );
    assert!(
        plan.units
            .iter()
            .any(|unit| unit.package_name == "format-kit")
    );
    assert!(!plan.units.iter().any(|unit| unit.package_name == "unused"));
    Ok(())
}

#[test]
fn unselected_dependency_members_are_excluded_from_planned_roots() -> Test {
    let p = Project::new()?;
    fs::write(
        p.0.join("Cargo.toml"),
        "[workspace]\nmembers = [\"app\", \"helper\", \"other\"]\nresolver = \"3\"\n",
    )?;
    let manifests = [
        (
            "app",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nhelper = { path = \"../helper\" }\n",
        ),
        (
            "helper",
            "[package]\nname = \"helper\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        ),
        (
            "other",
            "[package]\nname = \"other\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        ),
    ];
    for (name, manifest) in manifests {
        let dir = p.0.join(name);
        fs::create_dir_all(dir.join("src"))?;
        fs::write(dir.join("Cargo.toml"), manifest)?;
        fs::write(dir.join("src/lib.rs"), "pub fn value() -> i32 { 1 }\n")?;
    }
    fs::write(
        p.0.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\ndependencies = [\"helper\"]\n\n[[package]]\nname = \"helper\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"other\"\nversion = \"0.1.0\"\n",
    )?;
    let adapter = adapter_binary()?;
    let plan = plan_for(&p, &adapter, &["-p", "app"])?;
    assert_ne!(plan.roots, [] as [UnitId; 0]);
    assert!(plan.units.iter().any(|unit| unit.package_name == "helper"));
    assert!(!plan.units.iter().any(|unit| unit.package_name == "other"));
    for root in &plan.roots {
        let unit = plan
            .units
            .iter()
            .find(|unit| unit.unit_id == *root)
            .ok_or_else(|| CrabinaryError::InvalidInput {
                context: "test",
                detail: "planned root missing from units".into(),
            })?;
        assert_eq!(unit.package_name, "app");
    }
    Ok(())
}

#[test]
fn separate_target_directories_produce_distinct_planned_output_roots() -> Test {
    let p = Project::new()?;
    fs::write(p.0.join("src/lib.rs"), "pub fn value() -> i32 { 1 }\n")?;
    let adapter = adapter_binary()?;
    let mut targets = Vec::new();
    for dir in ["builds/one", "builds/two"] {
        let request = CliRequest {
            command: CliCommand::Check,
            workspace_root: p.0.clone(),
            args: vec!["--offline".into(), format!("--target-dir={dir}")],
            trust: WorkspaceTrust::Trusted(TrustGrant::full(p.0.clone())),
        };
        let options = inputs::Options::parse(&request)?;
        let (_, target, _, _) = options.plan(&request, &adapter)?;
        targets.push(target);
    }
    assert_eq!(targets[0], p.0.join("builds/one"));
    assert_eq!(targets[1], p.0.join("builds/two"));
    assert!(!targets[0].starts_with(&targets[1]));
    assert!(!targets[1].starts_with(&targets[0]));
    Ok(())
}

#[test]
fn split_output_roots_are_excluded_from_snapshots_but_source_edits_are_not() -> Test {
    let p = Project::new()?;
    let root = p.0.canonicalize()?;
    fs::create_dir_all(root.join(".cargo"))?;
    fs::write(
        root.join(".cargo/config.toml"),
        "[build]\ntarget-dir = 'products'\nbuild-dir = 'intermediate'\n",
    )?;
    let mut request = p.request(CliCommand::Check, &[]);
    request.args.clear();
    let configured = inputs::Options::parse_with_env(&request, |_| None)?;
    assert_eq!(configured.build_dir(), root.join("intermediate"));
    let overridden = inputs::Options::parse_with_env(&request, |name| {
        (name == "CARGO_BUILD_BUILD_DIR").then(|| OsString::from("{workspace-root}/generated"))
    })?;
    assert_eq!(overridden.build_dir(), root.join("generated"));
    let before = overridden.snapshot()?;
    for output in ["products", "generated"] {
        let dir = root.join(output).join("debug");
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("artifact"), b"generated")?;
    }
    assert_eq!(overridden.snapshot()?, before);
    fs::write(root.join("src/lib.rs"), "pub fn changed() {}\n")?;
    assert_ne!(overridden.snapshot()?, before);
    Ok(())
}

#[test]
fn cli_runs_generated_bytes_from_build_dir_and_places_binary_in_target_dir() -> Test {
    let p = Project::new()?;
    let root = p.0.canonicalize()?;
    fs::write(
        root.join("build.rs"),
        r#"fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::var("OUT_DIR")?;
    std::fs::write(std::path::Path::new(&dir).join("generated"), dir.as_bytes())?;
    Ok(())
}
"#,
    )?;
    fs::write(
        root.join("src/main.rs"),
        r#"fn main() { print!("{}", include_str!(concat!(env!("OUT_DIR"), "/generated"))); }"#,
    )?;
    let cli = cli_binary()?;
    let adapter = adapter_binary()?;
    let store = Scratch::new()?;
    let build = root.join("intermediate");
    let target = root.join("products");
    let output = fixture_command(&cli, &root)
        .env("CRABINARY_BIN", &cli)
        .env("CRABINARY_ADAPTER_BIN", adapter)
        .env("CRABINARY_STORE_DIR", &store.0)
        .env("CARGO_BUILD_JOBS", "1")
        .env("CARGO_TARGET_DIR", &target)
        .env("CARGO_BUILD_BUILD_DIR", &build)
        .args(["run", "--offline", "--locked"])
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let generated = Path::new(std::str::from_utf8(&output.stdout)?);
    assert!(generated.starts_with(&build));
    assert_eq!(fs::read(generated.join("generated"))?, output.stdout);
    assert!(target.join("debug/probe").is_file());
    Ok(())
}

#[test]
fn templated_build_dir_and_default_target_directory_supply_the_executable() -> Test {
    let p = Project::new()?;
    let templated = p.0.join("templated");
    fs::create_dir_all(templated.join("debug"))?;
    fs::write(templated.join("debug").join("crabinary"), b"")?;
    let found = inputs::target_binary("crabinary", Some(&p.0), |key| {
        (key == "CARGO_BUILD_BUILD_DIR").then(|| OsString::from("{workspace-root}/templated"))
    });
    assert_eq!(found, Some(templated.join("debug").join("crabinary")));
    let default = Project::new()?;
    fs::create_dir_all(default.0.join("target/release"))?;
    fs::write(default.0.join("target/release/crabinary"), b"")?;
    let found = inputs::target_binary("crabinary", Some(&default.0), |_| None);
    assert_eq!(found, Some(default.0.join("target/release/crabinary")));
    Ok(())
}

#[test]
fn planned_roots_match_selected_package_and_targets() -> Test {
    let p = Project::new()?;
    fs::write(p.0.join("src/lib.rs"), "pub fn value() -> i32 { 1 }\n")?;
    fs::write(
        p.0.join("src/main.rs"),
        "fn main() { std::process::exit(probe::value()); }\n",
    )?;
    fs::create_dir_all(p.0.join("src/bin"))?;
    fs::write(p.0.join("src/bin/tool.rs"), "fn main() {}\n")?;
    fs::create_dir_all(p.0.join("tests"))?;
    fs::write(p.0.join("tests/it.rs"), "#[test]\nfn it() {}\n")?;
    fs::create_dir_all(p.0.join("examples"))?;
    fs::write(p.0.join("examples/ex.rs"), "fn main() {}\n")?;
    let adapter = adapter_binary()?;
    let cases = [
        (
            vec!["-p", "probe"],
            vec![
                ("probe", TargetKind::Lib),
                ("probe", TargetKind::Bin),
                ("tool", TargetKind::Bin),
            ],
        ),
        (
            vec!["-p", "probe", "--lib"],
            vec![("probe", TargetKind::Lib)],
        ),
        (
            vec!["-p", "probe", "--bin", "tool"],
            vec![("tool", TargetKind::Bin)],
        ),
        (
            vec!["-p", "probe", "--test", "it"],
            vec![("it", TargetKind::IntegrationTest)],
        ),
        (
            vec!["-p", "probe", "--example", "ex"],
            vec![("ex", TargetKind::Example)],
        ),
        (
            vec!["-p", "probe", "--all-targets"],
            vec![
                ("probe", TargetKind::Lib),
                ("probe", TargetKind::Bin),
                ("tool", TargetKind::Bin),
                ("it", TargetKind::IntegrationTest),
                ("ex", TargetKind::Example),
            ],
        ),
    ];
    for (args, expected) in &cases {
        let plan = plan_for(&p, &adapter, args)?;
        assert_eq!(root_targets(&plan)?, target_set(expected), "{args:?}");
    }
    Ok(())
}

#[test]
fn root_library_outputs_are_materialized_at_expected_target_paths() -> Test {
    let p = Project::new()?;
    fs::write(p.0.join("src/lib.rs"), "pub fn value() -> i32 { 7 }\n")?;
    for (command, artifact) in [
        (CliCommand::Build, "target/debug/libprobe.rlib"),
        (CliCommand::Check, "target/debug/libprobe.rmeta"),
    ] {
        let request = p.request(command, &[]);
        let options = inputs::Options::parse(&request)?;
        let store = crate::cache::GenerationStore::open(crate::cache::default_store_dir()?)?;
        let policy = super::super::policy::AdmittedPolicy::new(
            &store,
            &request,
            options.config_id(&request, std::env::vars_os()),
        )?;
        let mut messages = Vec::new();
        let outcome = super::super::dag::execute(&request, &options, policy, &mut messages)?;
        assert_eq!(
            outcome.exit_code,
            0,
            "{}",
            String::from_utf8_lossy(&messages)
        );
        let path = p.0.join(artifact);
        assert!(path.is_file(), "missing {}", path.display());
    }
    Ok(())
}

#[test]
fn explain_flags_parse_in_separate_and_inline_spellings() -> Test {
    let project = Project::new()?;
    let first = project.request(CliCommand::Check, &["--explain"]);
    let first_options = inputs::Options::parse(&first)?;
    assert_eq!(first_options.explain, Some(inputs::ExplainMode::First));
    assert_eq!(first_options.explain_file, None);
    let full = project.request(CliCommand::Check, &["--explain=full"]);
    let full_options = inputs::Options::parse(&full)?;
    assert_eq!(full_options.explain, Some(inputs::ExplainMode::Full));
    let separate = project.request(CliCommand::Check, &["--explain-file", "cause.json"]);
    let separate_options = inputs::Options::parse(&separate)?;
    assert_eq!(separate_options.explain_file, Some("cause.json"));
    let inline = project.request(CliCommand::Check, &["--explain-file=cause.json"]);
    let inline_options = inputs::Options::parse(&inline)?;
    assert_eq!(inline_options.explain_file, Some("cause.json"));
    let invalid = project.request(CliCommand::Check, &["--explain=full-path"]);
    assert!(inputs::Options::parse(&invalid).is_err());
    Ok(())
}

#[test]
fn explain_presentation_flags_never_change_the_saved_key() -> Test {
    let p = Project::new()?;
    let base_request = p.request(CliCommand::Check, &[]);
    let base = inputs::Options::parse(&base_request)?;
    let expected = base.key_in(
        &base_request,
        vec![(OsString::from("HOME"), OsString::from("/home/user"))].into_iter(),
    )?;
    for args in [
        vec!["--explain"],
        vec!["--explain=full"],
        vec!["--explain-file", "cause.json"],
        vec!["--explain-file=cause.json"],
    ] {
        let request = p.request(CliCommand::Check, &args);
        let options = inputs::Options::parse(&request)?;
        assert_eq!(
            options.key_in(
                &request,
                vec![(OsString::from("HOME"), OsString::from("/home/user"))].into_iter(),
            )?,
            expected
        );
    }
    Ok(())
}

fn write_package(dir: &Path, name: &str) -> std::io::Result<()> {
    fs::create_dir_all(dir.join("src"))?;
    fs::write(
        dir.join("Cargo.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"),
    )?;
    fs::write(dir.join("src/lib.rs"), "pub fn value() -> i32 { 1 }\n")
}

#[test]
fn excluded_nested_package_is_not_a_member_and_resolves_as_own_workspace() -> Test {
    let p = Project::new()?;
    let root = p.0.canonicalize()?;
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"app\"]\nexclude = [\"tool\"]\nresolver = \"3\"\n",
    )?;
    write_package(&root.join("app"), "app")?;
    write_package(&root.join("tool"), "tool")?;
    fs::write(
        root.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\n",
    )?;
    fs::write(
        root.join("tool/Cargo.lock"),
        "version = 4\n\n[[package]]\nname = \"tool\"\nversion = \"0.1.0\"\n",
    )?;
    let adapter = adapter_binary()?;
    let at_root = CliRequest {
        command: CliCommand::Check,
        workspace_root: root.clone(),
        args: vec!["--offline".into(), "--target-dir=target".into()],
        trust: WorkspaceTrust::Trusted(TrustGrant::full(root.clone())),
    };
    let options = inputs::Options::parse(&at_root)?;
    let (plan, _, _, _) = options.plan(&at_root, &adapter)?;
    assert!(plan.units.iter().any(|unit| unit.package_name == "app"));
    assert!(!plan.units.iter().any(|unit| unit.package_name == "tool"));
    let tool = root.join("tool");
    let inside = CliRequest {
        command: CliCommand::Check,
        workspace_root: tool.clone(),
        args: vec![
            "--offline".into(),
            "--locked".into(),
            "--target-dir=target".into(),
        ],
        trust: WorkspaceTrust::Trusted(TrustGrant::full(tool.clone())),
    };
    let options = inputs::Options::parse(&inside)?;
    assert_eq!(options.root.canonicalize()?, tool);
    let (plan, target, _, _) = options.plan(&inside, &adapter)?;
    assert_eq!(target, tool.join("target"));
    assert_ne!(plan.units, [] as [crabinary_engine::plan::PlannedUnit; 0]);
    assert!(plan.units.iter().all(|unit| unit.package_name == "tool"));
    Ok(())
}

#[test]
fn glob_members_and_excludes_control_selection_and_workspace_root() -> Test {
    let p = Project::new()?;
    let root = p.0.canonicalize()?;
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/*\"]\nexclude = [\"crates/skip\"]\nresolver = \"3\"\n",
    )?;
    write_package(&root.join("crates/one"), "one")?;
    write_package(&root.join("crates/skip"), "skip")?;
    write_package(&root.join("loose"), "loose")?;
    fs::write(
        root.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = \"one\"\nversion = \"0.1.0\"\n",
    )?;
    let adapter = adapter_binary()?;
    let request = CliRequest {
        command: CliCommand::Check,
        workspace_root: root.clone(),
        args: vec!["--offline".into(), "--target-dir=target".into()],
        trust: WorkspaceTrust::Trusted(TrustGrant::full(root.clone())),
    };
    let options = inputs::Options::parse(&request)?;
    let (plan, _, _, _) = options.plan(&request, &adapter)?;
    assert!(plan.units.iter().any(|unit| unit.package_name == "one"));
    assert!(!plan.units.iter().any(|unit| unit.package_name == "skip"));
    assert!(!plan.units.iter().any(|unit| unit.package_name == "loose"));
    for (dir, expected) in [
        (root.join("crates/one"), root.clone()),
        (root.join("crates/skip"), root.join("crates/skip")),
    ] {
        let request = CliRequest {
            command: CliCommand::Check,
            workspace_root: dir.clone(),
            args: vec!["--offline".into(), "--target-dir=target".into()],
            trust: WorkspaceTrust::Trusted(TrustGrant::full(expected.clone())),
        };
        let options = inputs::Options::parse(&request)?;
        assert_eq!(options.root.canonicalize()?, expected);
    }
    Ok(())
}

#[test]
fn grants_at_the_owning_workspace_root_are_accepted_and_normalized() -> Test {
    let p = Project::new()?;
    let root = p.0.canonicalize()?;
    let member = root.join("crates").join("member");
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/member\"]\nresolver = \"3\"\n",
    )?;
    write_package(&member, "member")?;
    fs::write(
        root.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = \"member\"\nversion = \"0.1.0\"\n",
    )?;
    let nested = member.join("src");
    let by_subdirectory = CliRequest {
        command: CliCommand::Check,
        workspace_root: nested.clone(),
        args: Vec::new(),
        trust: WorkspaceTrust::Trusted(TrustGrant::full(root.clone())),
    };
    let by_manifest = CliRequest {
        command: CliCommand::Check,
        workspace_root: root.clone(),
        args: vec!["--manifest-path=crates/member/Cargo.toml".into()],
        trust: WorkspaceTrust::Trusted(TrustGrant::full(root.clone())),
    };
    for request in [by_subdirectory, by_manifest] {
        let options = inputs::Options::parse(&request)?;
        assert_eq!(options.root.canonicalize()?, root);
        let (resolved, key) = inputs::coordinator_target(&request)?;
        assert_eq!(resolved.canonicalize()?, root);
        assert_eq!(
            key.trust.grant().map(|grant| &grant.workspace_root),
            Some(&root)
        );
    }
    Ok(())
}

#[test]
fn narrow_member_grant_is_refused_for_other_members() -> Test {
    let p = Project::new()?;
    let root = p.0.canonicalize()?;
    let member = root.join("crates").join("member");
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/member\", \"crates/other\"]\nresolver = \"3\"\n",
    )?;
    write_package(&member, "member")?;
    write_package(&root.join("crates").join("other"), "other")?;
    fs::write(
        root.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = \"member\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"other\"\nversion = \"0.1.0\"\n",
    )?;
    let requests = [
        CliRequest {
            command: CliCommand::Build,
            workspace_root: member.clone(),
            args: vec!["-p".into(), "other".into(), "--locked".into()],
            trust: WorkspaceTrust::Trusted(TrustGrant::full(member.clone())),
        },
        CliRequest {
            command: CliCommand::Build,
            workspace_root: member.clone(),
            args: vec!["--workspace".into(), "--locked".into()],
            trust: WorkspaceTrust::Trusted(TrustGrant::full(member.clone())),
        },
        CliRequest {
            command: CliCommand::Check,
            workspace_root: member.clone(),
            args: vec!["--locked".into()],
            trust: WorkspaceTrust::Trusted(TrustGrant::full(member.clone())),
        },
    ];
    for request in &requests {
        let err = inputs::Options::parse(request)
            .err()
            .ok_or("narrow grant accepted")?;
        assert!(matches!(err, CrabinaryError::TrustDenied { .. }), "{err}");
    }
    Ok(())
}

#[test]
fn source_directories_named_target_are_walked_and_only_the_build_directory_is_skipped() -> Test {
    let p = Project::new()?;
    let root = p.0.canonicalize()?;
    fs::create_dir_all(root.join("src/bin/target"))?;
    fs::write(root.join("src/bin/target/main.rs"), "fn main() {}\n")?;
    fs::create_dir_all(root.join("src/target"))?;
    fs::write(
        root.join("src/target/lib.rs"),
        "pub fn value() -> i32 { 1 }\n",
    )?;
    fs::create_dir_all(root.join("target/debug"))?;
    fs::write(root.join("target/debug/artifact"), b"")?;
    let mut found = Vec::new();
    inputs::walk(&root, &[&root.join("target")], &mut found)?;
    assert!(found.contains(&root.join("src/bin/target/main.rs")));
    assert!(found.contains(&root.join("src/target/lib.rs")));
    assert!(
        !found
            .iter()
            .any(|entry| entry.starts_with(root.join("target")))
    );
    Ok(())
}

#[test]
fn build_script_cfg_includes_rustflags_cfg_entries() -> Test {
    let cfg = inputs::host_cfg(&["--cfg".to_owned(), "crabinary_probe".to_owned()])?;
    assert!(cfg.lines().any(|line| line == "crabinary_probe"));
    let p = Project::new()?;
    let root = p.0.canonicalize()?;
    fs::write(root.join("src/main.rs"), "fn main() {}\n")?;
    run_host_cfg_worker(&root, "build", "cfg_from_build_config", &[])?;
    Ok(())
}

#[test]
fn configured_cross_target_cannot_fall_back_to_native_planning() -> Test {
    let p = Project::new()?;
    let request = p.request(CliCommand::Check, &[]);
    fs::write(
        p.0.join("src/lib.rs"),
        "#[cfg(target_arch=\"wasm32\")] compile_error!(\"wrong\");\n",
    )?;
    let err = inputs::Options::parse_with_env(&request, |name| {
        (name == "CARGO_BUILD_TARGET").then(|| OsString::from("wasm32-unknown-unknown"))
    })
    .err()
    .ok_or("environment cross target ignored")?;
    assert!(err.to_string().contains("CARGO_BUILD_TARGET"), "{err}");
    let cargo = p.0.join(".cargo");
    fs::create_dir_all(&cargo)?;
    fs::write(cargo.join("config.toml"), "include=['targets.toml']\n")?;
    for value in ["'wasm32-unknown-unknown'", "['wasm32-unknown-unknown']"] {
        fs::write(
            cargo.join("targets.toml"),
            format!("[build]\ntarget={value}\n"),
        )?;
        let err = inputs::Options::parse_with_env(&request, |_| None)
            .err()
            .ok_or("configured cross target ignored")?;
        assert!(err.to_string().contains("build.target"), "{err}");
    }
    Ok(())
}

#[test]
fn unsupported_cargo_build_environment_is_rejected_not_ignored() {
    for name in [
        "CARGO_PROFILE_DEV_OPT_LEVEL",
        "CARGO_BUILD_TARGET",
        "CARGO_BUILD_RUSTC_WRAPPER",
    ] {
        let vars = [(OsString::from(name), OsString::from("1"))];
        assert!(
            inputs::EnvVars::from_vars(vars.into_iter()).is_err(),
            "{name}"
        );
    }
    assert!(
        inputs::EnvVars::from_vars(
            [(
                OsString::from("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS"),
                OsString::from("--cfg a")
            )]
            .into_iter()
        )
        .is_ok()
    );
}

#[test]
fn explicit_workspace_cannot_redirect_an_unlisted_package_to_the_root() -> Test {
    let p = Project::new()?;
    let root = p.0.canonicalize()?;
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='healthy'\nversion='0.1.0'\nedition='2024'\n\
         [workspace]\nmembers=['good']\n",
    )?;
    fs::write(root.join("src/lib.rs"), "pub fn healthy() {}\n")?;
    write_package(&root.join("good"), "good")?;
    let bad = root.join("bad");
    write_package(&bad, "bad")?;
    fs::write(
        bad.join("Cargo.toml"),
        "[package]\nname='bad'\nversion='0.1.0'\nedition='2024'\nworkspace='..'\n",
    )?;
    fs::write(bad.join("src/lib.rs"), "compile_error!(\"bad\");\n")?;
    let mut request = p.request(CliCommand::Check, &[]);
    request.workspace_root = bad;
    assert!(inputs::workspace_root_for(&request).is_err());
    let err = inputs::Options::parse(&request)
        .err()
        .ok_or("unlisted explicit workspace member accepted")?;
    assert!(err.to_string().contains("workspace"), "{err}");
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers=['good','bad']\nresolver='3'\n",
    )?;
    assert_eq!(inputs::workspace_root_for(&request)?, root);
    assert_eq!(inputs::Options::parse(&request)?.root, root);
    Ok(())
}

#[test]
fn nearest_workspace_that_does_not_list_the_package_is_an_error() -> Test {
    let p = Project::new()?;
    let root = p.0.canonicalize()?;
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"app\"]\nresolver = \"3\"\n",
    )?;
    write_package(&root.join("app"), "app")?;
    write_package(&root.join("stray"), "stray")?;
    fs::write(root.join("Cargo.lock"), "version = 4\n")?;
    let request = CliRequest {
        command: CliCommand::Check,
        workspace_root: root.join("stray"),
        args: Vec::new(),
        trust: WorkspaceTrust::Trusted(TrustGrant::full(root.clone())),
    };
    let err = inputs::Options::parse(&request)
        .err()
        .ok_or("stray package accepted")?;
    assert!(err.to_string().contains("workspace"), "{err}");
    Ok(())
}

#[test]
fn config_env_ignores_other_tables_and_honors_force_and_relative() -> Test {
    let p = Project::new()?;
    let root = p.0.canonicalize()?;
    fs::create_dir_all(root.join(".cargo"))?;
    fs::write(
        root.join(".cargo/config.toml"),
        "[build]\njobs = 1\n\n[env]\n\
         CRABINARY_ENV_PLAIN = \"plain-value\"\n\
         CRABINARY_ENV_FORCE = { value = \"forced-value\", force = true }\n\
         CRABINARY_ENV_RELATIVE = { value = \"relative-dir\", relative = true }\n",
    )?;
    fs::write(
        root.join("src/main.rs"),
        "fn main() {\n    println!(\n        \"{}|{}|{}\",\n        std::env::var(\"CRABINARY_ENV_PLAIN\").unwrap_or_default(),\n        std::env::var(\"CRABINARY_ENV_FORCE\").unwrap_or_default(),\n        std::env::var(\"CRABINARY_ENV_RELATIVE\").unwrap_or_default(),\n    );\n}\n",
    )?;
    let cli = cli_binary()?;
    let adapter = adapter_binary()?;
    let store = Scratch::new()?;
    let target = format!("--target-dir={}", root.join("target").display());
    let output = fixture_command(&cli, &root.join("src"))
        .env("CRABINARY_BIN", &cli)
        .env("CRABINARY_ADAPTER_BIN", &adapter)
        .env("CRABINARY_STORE_DIR", &store.0)
        .env("CRABINARY_ENV_PLAIN", "outer-plain")
        .env("CRABINARY_ENV_FORCE", "outer-force")
        .args(["run", "--locked", &target])
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let printed = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        printed.trim(),
        format!(
            "outer-plain|forced-value|{}",
            root.join("relative-dir").display()
        )
    );
    Ok(())
}

fn inputs_child_test_name(name: &str) -> String {
    let module = module_path!();
    let module = module.strip_prefix("crabinary::").unwrap_or(module);
    format!("{module}::{name}")
}

#[test]
fn host_cfg_rustflags_worker() -> Test {
    let Ok(root) = std::env::var("CRABINARY_INPUTS_HOST_CFG_ROOT") else {
        return Ok(());
    };
    let root = Path::new(&root).canonicalize()?;
    let mode = std::env::var("CRABINARY_INPUTS_CONFIG_MODE").unwrap_or_default();
    let config = if mode == "conditional" {
        "[build]\nrustflags=['--cfg','cfg_from_build_config']\n\
         [target.'cfg(unix)']\nrustflags=['--cfg','marker']\n\
         [target.'cfg(windows)']\nrustflags=['--cfg','wrong_platform']\n"
    } else if mode == "build" {
        "[build]\nrustflags = [\"--cfg\", \"cfg_from_build_config\"]\n"
    } else {
        "[build]\nrustflags = [\"--cfg\", \"cfg_from_build_config\"]\n[target.x86_64-unknown-linux-gnu]\nrustflags = [\"--cfg\", \"cfg_from_target_config\"]\n"
    };
    fs::create_dir_all(root.join(".cargo"))?;
    fs::write(root.join(".cargo/config.toml"), config)?;
    let request = CliRequest {
        command: CliCommand::Check,
        workspace_root: root.clone(),
        args: vec!["--offline".into(), "--locked".into()],
        trust: WorkspaceTrust::Trusted(TrustGrant::full(root.clone())),
    };
    let adapter = adapter_binary()?;
    let options = inputs::Options::parse(&request)?;
    let (_, _, cfg, _) = options.plan(&request, &adapter)?;
    let expected = std::env::var("CRABINARY_INPUTS_EXPECT_CFG")?;
    assert!(cfg.lines().any(|line| line == expected), "{cfg}");
    assert!(!cfg.lines().any(|line| line == "wrong_platform"), "{cfg}");
    if expected != "cfg_from_build_config" {
        assert!(
            !cfg.lines().any(|line| line == "cfg_from_build_config"),
            "{cfg}"
        );
    }
    if expected != "cfg_from_target_config" {
        assert!(
            !cfg.lines().any(|line| line == "cfg_from_target_config"),
            "{cfg}"
        );
    }
    Ok(())
}

#[test]
fn host_cfg_receives_config_build_and_target_rustflags() -> Test {
    let p = Project::new()?;
    let root = p.0.canonicalize()?;
    fs::write(root.join("src/main.rs"), "fn main() {}\n")?;
    run_host_cfg_worker(&root, "build", "cfg_from_build_config", &[])?;
    run_host_cfg_worker(&root, "both", "cfg_from_target_config", &[])?;
    Ok(())
}

#[test]
fn matched_platform_flags_override_build_flags_in_generator_cfg() -> Test {
    let p = Project::new()?;
    fs::write(p.0.join("src/main.rs"), "fn main() {}\n")?;
    fs::write(p.0.join("build.rs"), "fn main() {}\n")?;
    run_host_cfg_worker(&p.0, "conditional", "marker", &[])
}

#[test]
fn env_rustflags_win_over_config_rustflags() -> Test {
    let p = Project::new()?;
    let root = p.0.canonicalize()?;
    fs::write(root.join("src/main.rs"), "fn main() {}\n")?;
    run_host_cfg_worker(
        &root,
        "both",
        "env_rustflag",
        &[("RUSTFLAGS", "--cfg env_rustflag")],
    )?;
    run_host_cfg_worker(
        &root,
        "both",
        "encoded_rustflag",
        &[("CARGO_ENCODED_RUSTFLAGS", "--cfg\u{1f}encoded_rustflag")],
    )?;
    Ok(())
}

#[test]
fn chained_cfg_keeps_second_pass_flags_and_uses_final_cfg_for_linker_and_deps() -> Test {
    let parent = Scratch::new()?;
    let app = parent.0.join("app");
    let helper = parent.0.join("helper");
    write_package(&app, "app")?;
    write_package(&helper, "helper")?;
    fs::write(app.join("src/main.rs"), "fn main() {}\n")?;
    fs::write(app.join("build.rs"), "fn main() {}\n")?;
    fs::write(
        app.join("Cargo.toml"),
        "[package]\nname='app'\nversion='0.1.0'\nedition='2024'\n\
         [target.'cfg(fast)'.dependencies]\nhelper={path='../helper'}\n",
    )?;
    fs::write(
        app.join("Cargo.lock"),
        "version=4\n[[package]]\nname='app'\nversion='0.1.0'\ndependencies=['helper']\n\
         [[package]]\nname='helper'\nversion='0.1.0'\n",
    )?;
    run_chained_cfg_worker(&app)?;
    run_chained_cfg_worker(&app)?;
    Ok(())
}

#[test]
fn chained_cfg_flags_worker() -> Test {
    let Ok(root) = std::env::var("CRABINARY_INPUTS_CHAINED_CFG_ROOT") else {
        return Ok(());
    };
    let root = Path::new(&root).canonicalize()?;
    fs::create_dir_all(root.join(".cargo"))?;
    fs::write(
        root.join(".cargo/config.toml"),
        "[target.'cfg(unix)']\nrustflags=['--cfg=fast']\n\
         [target.'cfg(fast)']\nrustflags=['-Cdebuginfo=1']\nlinker='cc'\n\
         [target.'cfg(not(fast))']\nlinker='/bin/false'\n",
    )?;
    let request = CliRequest {
        command: CliCommand::Check,
        workspace_root: root.clone(),
        args: vec!["--offline".into(), "--locked".into()],
        trust: WorkspaceTrust::Trusted(TrustGrant::full(root.clone())),
    };
    let adapter = adapter_binary()?;
    let options = inputs::Options::parse(&request)?;
    let (plan, _, cfg, _) = options.plan(&request, &adapter)?;
    assert!(cfg.lines().any(|line| line == "fast"), "{cfg}");
    assert!(
        plan.units.iter().any(|unit| unit.package_name == "helper"),
        "dependency gated by cfg(fast) is missing from the plan"
    );
    for unit in &plan.units {
        assert!(
            !unit.rustflags.iter().any(|flag| flag == "-Cdebuginfo=1"),
            "third-pass flag leaked into {} unit",
            unit.package_name
        );
    }
    let bin = plan
        .units
        .iter()
        .find(|unit| unit.package_name == "app" && unit.kind == TargetKind::Bin)
        .ok_or("missing app binary unit")?;
    assert_eq!(
        bin.rustflags
            .iter()
            .map(String::as_str)
            .skip(bin.rustflags.len().saturating_sub(2))
            .collect::<Vec<_>>(),
        ["-Clinker=cc", "--cfg=fast"]
    );
    assert!(bin.cfg.iter().any(|cfg| cfg == "fast"), "{:?}", bin.cfg);
    let script = plan
        .units
        .iter()
        .find(|unit| unit.script_env.is_some())
        .ok_or("missing build script unit")?;
    let script_env = script.script_env.as_ref().ok_or("missing script env")?;
    assert_eq!(
        script_env
            .rustflags
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["--cfg=fast"]
    );
    Ok(())
}

fn run_chained_cfg_worker(root: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let exe = std::env::current_exe()?;
    let output = std::process::Command::new(exe)
        .arg("--exact")
        .arg(inputs_child_test_name("chained_cfg_flags_worker"))
        .arg("--nocapture")
        .env("CRABINARY_INPUTS_CHAINED_CFG_ROOT", root)
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("CARGO_BUILD_RUSTFLAGS")
        .env_remove("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS")
        .output()?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.status.success(), "{text}");
    Ok(())
}

#[test]
fn target_dir_snapshot_worker() -> Test {
    let Ok(root) = std::env::var("CRABINARY_INPUTS_TARGET_ROOT") else {
        return Ok(());
    };
    let root = Path::new(&root).canonicalize()?;
    let request = CliRequest {
        command: CliCommand::Check,
        workspace_root: root.clone(),
        args: vec!["--offline".into()],
        trust: WorkspaceTrust::Trusted(TrustGrant::full(root.clone())),
    };
    let options = inputs::Options::parse(&request)?;
    let before = options.snapshot()?;
    fs::create_dir_all(root.join("generated-target/debug"))?;
    fs::write(root.join("generated-target/debug/artifact"), b"generated")?;
    let after = options.snapshot()?;
    assert_eq!(before, after);
    Ok(())
}

fn run_host_cfg_worker(
    root: &Path,
    mode: &str,
    expect: &str,
    extra: &[(&str, &str)],
) -> Result<(), Box<dyn std::error::Error>> {
    let exe = std::env::current_exe()?;
    let mut command = std::process::Command::new(exe);
    command
        .arg("--exact")
        .arg(inputs_child_test_name("host_cfg_rustflags_worker"))
        .arg("--nocapture")
        .env("CRABINARY_INPUTS_HOST_CFG_ROOT", root)
        .env("CRABINARY_INPUTS_CONFIG_MODE", mode)
        .env("CRABINARY_INPUTS_EXPECT_CFG", expect)
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS");
    for (key, value) in extra {
        command.env(key, value);
    }
    let status = command.status()?;
    assert!(status.success());
    Ok(())
}

fn run_target_snapshot_worker(
    root: &Path,
    config: Option<&str>,
    cargo_target_dir: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(config) = config {
        fs::create_dir_all(root.join(".cargo"))?;
        fs::write(root.join(".cargo/config.toml"), config)?;
    }
    let exe = std::env::current_exe()?;
    let mut command = std::process::Command::new(exe);
    command
        .arg("--exact")
        .arg(inputs_child_test_name("target_dir_snapshot_worker"))
        .arg("--nocapture")
        .env("CRABINARY_INPUTS_TARGET_ROOT", root)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .env_remove("CARGO_BUILD_BUILD_DIR");
    if let Some(dir) = cargo_target_dir {
        command.env("CARGO_TARGET_DIR", dir);
    }
    let status = command.status()?;
    assert!(status.success());
    Ok(())
}

#[test]
fn config_build_target_dir_inside_workspace_is_excluded_from_snapshot() -> Test {
    let p = Project::new()?;
    let root = p.0.canonicalize()?;
    fs::write(root.join("src/main.rs"), "fn main() {}\n")?;
    run_target_snapshot_worker(
        &root,
        Some("[build]\ntarget-dir = \"generated-target\"\n"),
        None,
    )
}

#[test]
fn cargo_target_dir_inside_workspace_is_excluded_from_snapshot() -> Test {
    let p = Project::new()?;
    let root = p.0.canonicalize()?;
    fs::write(root.join("src/main.rs"), "fn main() {}\n")?;
    run_target_snapshot_worker(&root, None, Some("generated-target"))
}

#[test]
fn policy_log_environment_never_changes_the_saved_key() -> Test {
    let p = Project::new()?;
    let request = p.request(CliCommand::Check, &[]);
    let options = inputs::Options::parse(&request)?;
    let base = vec![(OsString::from("HOME"), OsString::from("/home/user"))];
    let expected = options.key_in(&request, base.iter().cloned())?;
    let mut with_policy_log = base.clone();
    with_policy_log.push((
        OsString::from("CRABINARY_POLICY_LOG"),
        OsString::from("/tmp/crabinary-policy.log"),
    ));
    assert_eq!(
        options.key_in(&request, with_policy_log.iter().cloned())?,
        expected
    );
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn forced_child_rustc_cannot_mask_inherited_planner_rustc() -> Test {
    let p = Project::new()?;
    fs::write(p.0.join("src/lib.rs"), "pub fn value() {}\n")?;
    fs::create_dir_all(p.0.join(".cargo"))?;
    let config = p.0.join(".cargo/config.toml");
    fs::write(&config, "[env]\nRUSTC={value='rustc',force=true}\n")?;
    let request = p.request(CliCommand::Check, &[]);
    let options = inputs::Options::parse_with_env(&request, |_| None)?;
    let key = |options: &inputs::Options, rustc: &str| {
        let vars = [(OsString::from("RUSTC"), OsString::from(rustc))];
        options.key_in(&request, vars.into_iter())
    };
    let inherited_rustc = key(&options, "rustc")?;
    assert_ne!(inherited_rustc, key(&options, "/bin/false")?);
    let cli = cli_binary()?;
    for (rustc, succeeds) in [("rustc", true), ("/bin/false", false)] {
        let store = Scratch::new()?;
        let output = fixture_command(&cli, &p.0)
            .env("CRABINARY_BIN", &cli)
            .env("CRABINARY_ADAPTER_BIN", adapter_binary()?)
            .env("CRABINARY_STORE_DIR", &store.0)
            .env("RUSTC", rustc)
            .args(["check", "--offline", "--locked"])
            .output()?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.status.success(), succeeds, "{rustc}: {text}");
    }
    fs::write(&config, "[env]\nRUSTC={value='/bin/false',force=true}\n")?;
    let child_options = inputs::Options::parse_with_env(&request, |_| None)?;
    assert_ne!(
        inherited_rustc.config_id,
        key(&child_options, "rustc")?.config_id
    );
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn non_utf8_encoded_rustflags_with_cfg_are_rejected_not_dropped() -> Test {
    use std::os::unix::ffi::OsStringExt;

    let p = Project::new()?;
    let store = Scratch::new()?;
    fs::write(
        p.0.join("src/lib.rs"),
        "#[cfg(broken)] compile_error!(\"broken\");\npub fn value() {}\n",
    )?;
    let encoded =
        OsString::from_vec(b"--cfg\x1fbroken\x1f-Clinker=/tmp/\xff-crabinary-linker".to_vec());
    let err = inputs::EnvVars::from_vars(
        [(OsString::from("CARGO_ENCODED_RUSTFLAGS"), encoded.clone())].into_iter(),
    )
    .err()
    .ok_or("non-UTF8 encoded rustflags dropped")?;
    assert!(
        matches!(err, crate::error::CrabinaryError::InvalidInput { .. }),
        "{err}"
    );
    assert!(err.to_string().contains("CARGO_ENCODED_RUSTFLAGS"), "{err}");
    assert!(err.to_string().contains("UTF-8"), "{err}");
    let cli = cli_binary()?;
    let output = fixture_command(&cli, &p.0)
        .env("CRABINARY_BIN", &cli)
        .env("CRABINARY_ADAPTER_BIN", adapter_binary()?)
        .env("CRABINARY_STORE_DIR", &store.0)
        .env("CARGO_ENCODED_RUSTFLAGS", encoded)
        .args(["check", "--offline", "--locked"])
        .output()?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!output.status.success(), "{text}");
    assert!(text.contains("CARGO_ENCODED_RUSTFLAGS"), "{text}");
    assert!(text.contains("UTF-8"), "{text}");
    Ok(())
}
