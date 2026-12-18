use super::*;
use std::collections::{BTreeSet, HashSet};

fn base_input<'a>(root_manifest_toml: &'a str, lockfile_toml: &'a str) -> WorkspacePlanInput<'a> {
    WorkspacePlanInput {
        snapshot: SavedDisk(SnapshotHash::hash_bytes(root_manifest_toml.as_bytes())),
        toolchain: SnapshotHash::hash_bytes(b"rustc-1.100.1"),
        workspace_root: "/ws",
        root_manifest_toml,
        member_manifests: &[],
        files: &["src/lib.rs"],
        dependency_manifests: &[],
        options: PlanOptions {
            target_cfg: &["unix"],
            host_cfg: &["unix"],
            ..PlanOptions::default()
        },
        lockfile_toml,
        config: CargoConfigInputs::default(),
        target_triple: NATIVE_LINUX_X86_64,
        host_triple: NATIVE_LINUX_X86_64,
        command: PlanCommand::Build,
        package_filter: &[],
        features: &[],
        all_features: false,
        no_default_features: false,
        release: false,
    }
}

#[test]
fn same_version_sources_and_renames_are_not_interchangeable()
-> Result<(), Box<dyn std::error::Error>> {
    let mut input = base_input(
        "[package]\nname='app'\nversion='1.0.0'\n[dependencies]\nprimary={package='codec',version='1'}\nmirror={registry='internal',package='codec',version='1'}",
        "version=4\n[[package]]\nname='app'\nversion='1.0.0'\ndependencies=['codec 1.0.0 (registry+https://github.com/rust-lang/crates.io-index)','codec 1.0.0 (registry+https://internal)']\n[[package]]\nname='codec'\nversion='1.0.0'\nsource='registry+https://internal'\n[[package]]\nname='codec'\nversion='1.0.0'\nsource='registry+https://github.com/rust-lang/crates.io-index'",
    );
    input.config.registries = &[("internal", "registry+https://internal")];
    input.files = &["src/lib.rs", "/one/src/lib.rs", "/two/src/lib.rs"];
    let codec = "[package]\nname='codec'\nversion='1.0.0'";
    let manifests = [
        DependencyManifest {
            path: "/two/Cargo.toml",
            text: codec,
            source: Some("registry+https://internal"),
        },
        DependencyManifest {
            path: "/one/Cargo.toml",
            text: codec,
            source: Some("registry+https://github.com/rust-lang/crates.io-index"),
        },
    ];
    input.dependency_manifests = &manifests;
    let plan = plan_from_saved_disk(&input)?;
    let app = plan.units.last().ok_or("no app")?;
    assert_eq!(app.externs[0].crate_root, Path::new("/one/src/lib.rs"));
    assert_eq!(app.externs[1].crate_root, Path::new("/two/src/lib.rs"));
    assert_ne!(app.externs[0].unit_id, app.externs[1].unit_id);
    let renamed = input.root_manifest_toml.replace("primary", "other_alias");
    input.root_manifest_toml = &renamed;
    let other = plan_from_saved_disk(&input)?;
    assert_ne!(
        app.unit_id,
        other.units.last().ok_or("no renamed app")?.unit_id
    );
    assert_eq!(
        app.deps,
        other.units.last().ok_or("missing renamed app")?.deps
    );
    Ok(())
}

#[test]
fn unsupported_configuration_and_special_linking_cannot_extend_reuse() -> Result<(), CrabinaryError>
{
    let mut input = base_input("[package]\nname='app'\nversion='1.0.0'", "");
    input.config.config_tomls = &[("config.toml", "[build]\nrustc-wrapper='wrapper'")];
    let unsupported = plan_from_saved_disk(&input)?;
    assert_eq!(
        unsupported.fallback_reason,
        Some(FallbackReason::UnsupportedCargoFeature)
    );
    assert!(
        unsupported
            .settings_audit
            .iter()
            .any(|setting| setting.classification.is_none()
                && setting.raw_setting.contains("rustc-wrapper"))
    );
    input.config.config_tomls = &[];
    input.config.env_rustflags = Some("-C link-arg=-Tcustom.ld");
    let special = plan_from_saved_disk(&input)?;
    assert_eq!(
        special.units[0].codegen_path,
        CodegenPath::Reference(FallbackReason::CompatibilityExclusion)
    );
    Ok(())
}

const NO_FEATURES: &str = "cfg(feature, values())";

fn assert_flags(unit: &PlannedUnit, lints: &[&str], expected_features: &str, user: &[&str]) {
    let automatic = [
        "--check-cfg",
        "cfg(docsrs,test)",
        "--check-cfg",
        expected_features,
    ];
    assert_eq!(unit.rustflags, [lints, &automatic, user].concat());
}

fn check_predicate(
    unit: &PlannedUnit,
    predicate: &str,
    expected_status: i32,
) -> Result<(), Box<dyn std::error::Error>> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let mut rustc = Command::new("rustc")
        .args([
            "--crate-type=lib",
            "--emit=metadata",
            "--error-format=json",
            "--edition",
            &unit.edition,
        ])
        .args(&unit.rustflags)
        .args(["-o", "-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    writeln!(
        rustc.stdin.take().ok_or("missing compiler input")?,
        "#[cfg({predicate})] pub fn f() {{}}"
    )?;
    let output = rustc.wait_with_output()?;
    let diagnostics = String::from_utf8(output.stderr)?;
    assert_eq!(
        output.status.code(),
        Some(expected_status),
        "{predicate}: {diagnostics}"
    );
    if expected_status != 0 {
        assert!(
            diagnostics.contains(r#""code":"unexpected_cfgs""#),
            "{diagnostics}"
        );
    }
    Ok(())
}

#[test]
fn cargo_cfg_checks_reject_typos_without_a_custom_list() -> Result<(), Box<dyn std::error::Error>> {
    let input = base_input(
        "[package]\nname='app'\nedition='2024'\n[lints.rust]\nunexpected_cfgs='deny'",
        "",
    );
    let plan = plan_from_saved_disk(&input)?;
    let unit = &plan.units[0];
    check_predicate(unit, "any(docsrs, test, doc, doctest)", 0)?;
    check_predicate(unit, "misspelled", 1)?;
    check_predicate(unit, r#"feature="missing""#, 1)?;
    assert_eq!(unit.cfg, Vec::<String>::new());
    assert!(matches!(unit.codegen_path, CodegenPath::DevPolicy { .. }));
    assert_eq!(plan.fallback_reason, None);
    Ok(())
}

#[test]
fn cargo_cfg_checks_merge_custom_and_inactive_features_but_not_private_dependencies()
-> Result<(), Box<dyn std::error::Error>> {
    let manifest = "[package]\nname='app'\nedition='2024'\n\
        [dependencies]\noptional-alias={path='implicit',package='implicit',optional=true}\n\
        hidden={path='hidden',optional=true}\n\
        [features]\nlatent=[]\ngroup=['dep:hidden']\ndefault=['live']\nlive=[]\n\
        [lints.rust]\nunexpected_cfgs={level='deny',check-cfg=['cfg(local)']}";
    let plan = plan_from_saved_disk(&base_input(manifest, ""))?;
    let unit = &plan.units[0];
    assert_eq!(unit.features, ["default", "live"]);
    assert_eq!(unit.cfg, ["feature=\"default\"", "feature=\"live\""]);
    check_predicate(
        unit,
        r#"any(local, docsrs, test, feature="optional-alias", feature="latent", feature="group", feature="default", feature="live")"#,
        0,
    )?;
    check_predicate(unit, r#"feature="hidden""#, 1)?;
    assert!(matches!(unit.codegen_path, CodegenPath::DevPolicy { .. }));
    assert_eq!(plan.fallback_reason, None);
    Ok(())
}

#[test]
fn cargo_cfg_checks_key_inactive_declarations_independently_of_activation()
-> Result<(), CrabinaryError> {
    let package = "[package]\nname='app'\nedition='2024'\n[features]\nactive=[]";
    let changed = format!("{package}\nlatent=[]");
    let before = plan_from_saved_disk(&base_input(package, ""))?;
    let after = plan_from_saved_disk(&base_input(&changed, ""))?;
    let (old, new) = (&before.units[0], &after.units[0]);
    assert_eq!(old.cfg, new.cfg);
    assert_ne!(old.config_id, new.config_id);
    assert_ne!(old.unit_id, new.unit_id);
    Ok(())
}

#[test]
fn manifest_lint_levels_change_compilation_and_identity() -> Result<(), CrabinaryError> {
    let package = "[package]\nname='app'\nedition='2024'";
    let baseline = plan_from_saved_disk(&base_input(package, ""))?;
    let mut previous = (baseline.units[0].config_id, baseline.units[0].unit_id);
    for level in ["allow", "warn", "deny", "forbid"] {
        let manifest = format!("{package}\n[lints.rust]\nunused_variables='{level}'");
        let plan = plan_from_saved_disk(&base_input(&manifest, ""))?;
        let flag = format!("--{level}=unused_variables");
        let unit = &plan.units[0];
        assert_flags(unit, &[&flag], NO_FEATURES, &[]);
        assert_ne!(unit.config_id, previous.0);
        assert_ne!(unit.unit_id, previous.1);
        assert!(
            plan.settings_audit
                .iter()
                .any(|entry| { entry.raw_setting == flag && entry.classification.is_some() })
        );
        let detailed =
            format!("{package}\n[lints.rust]\nunused_variables={{level='{level}',priority=0}}");
        assert_eq!(
            plan_from_saved_disk(&base_input(&detailed, ""))?.units[0].unit_id,
            unit.unit_id
        );
        previous = (unit.config_id, unit.unit_id);
    }
    Ok(())
}

#[test]
fn inherited_lint_priority_precedes_user_flags_without_leaking_to_dependencies()
-> Result<(), Box<dyn std::error::Error>> {
    let mut input = base_input(
        "[workspace]\nmembers=['app','helper']\nresolver='3'\n\
         [workspace.lints.rust]\nunused_variables={level='deny',priority=127}\n\
         dead_code='allow'\nunused={level='warn',priority=-128}\nunsafe_code='forbid'\n\
         unexpected_cfgs={level='deny',check-cfg=['cfg(local)']}",
        "",
    );
    input.member_manifests = &[
        (
            "app/Cargo.toml",
            "[package]\nname='app'\n[lints]\nworkspace=true\n[dependencies]\nhelper={path='../helper'}",
        ),
        (
            "helper/Cargo.toml",
            "[package]\nname='helper'\n[lints.rust]\nunused_imports='warn'",
        ),
    ];
    input.files = &["app/src/lib.rs", "app/build.rs", "helper/src/lib.rs"];
    input.package_filter = &["app"];
    input.options.explicit_target = true;
    input.config.env_rustflags = Some("-Aunused_variables");
    let plan = plan_from_saved_disk(&input)?;
    let script = plan
        .units
        .iter()
        .find(|u| u.is_host)
        .ok_or("no generator")?;
    let lib = plan.units.last().ok_or("no library")?;
    let helper = plan
        .units
        .iter()
        .find(|u| u.package_name == "helper")
        .ok_or("no dependency")?;
    assert_flags(
        helper,
        &["--warn=unused_imports"],
        NO_FEATURES,
        &["-Aunused_variables"],
    );
    assert_flags(
        script,
        &[
            "--warn=unused",
            "--forbid=unsafe_code",
            "--deny=unexpected_cfgs",
            "--allow=dead_code",
            "--deny=unused_variables",
            "--check-cfg",
            "cfg(local)",
        ],
        NO_FEATURES,
        &[],
    );
    assert_eq!(
        script.script_env.as_ref().ok_or("no script env")?.rustflags,
        ["-Aunused_variables"]
    );
    let (last, earlier) = lib.rustflags.split_last().ok_or("no lint flags")?;
    assert_eq!(last, "-Aunused_variables");
    assert_eq!(earlier, script.rustflags);
    assert_eq!(plan.fallback_reason, None);
    Ok(())
}

#[test]
fn only_non_path_dependencies_cap_manifest_and_environment_lints() -> Result<(), CrabinaryError> {
    let leaf = "[package]\nname='leaf'\nversion='1.0.0'\n[lints.rust]\nunused_variables='deny'";
    for (spec, source, expected) in [
        ("{path='leaf'}", None, &["--deny=unused_variables"][..]),
        (
            "'1'",
            Some("registry+https://github.com/rust-lang/crates.io-index"),
            &["--cap-lints", "allow"][..],
        ),
    ] {
        let manifest =
            format!("[package]\nname='app'\nedition='2024'\n[dependencies]\nleaf={spec}");
        let dependency = [DependencyManifest {
            path: "leaf/Cargo.toml",
            text: leaf,
            source,
        }];
        let mut input = base_input(&manifest, "");
        input.dependency_manifests = &dependency;
        input.files = &["src/lib.rs", "leaf/src/lib.rs"];
        input.config.env_rustflags = Some("-Dwarnings");
        let plan = plan_from_saved_disk(&input)?;
        assert_flags(&plan.units[0], expected, NO_FEATURES, &["-Dwarnings"]);
        assert_flags(&plan.units[1], &[], NO_FEATURES, &["-Dwarnings"]);
        assert_eq!(plan.fallback_reason, None);
    }
    Ok(())
}

#[test]
fn invalid_lint_policies_cannot_be_silently_ignored() {
    for lints in [
        "[lints]\nworkspace=true",
        "[lints]\nworkspace=false",
        "[workspace.lints.rust]\nunused='warn'\n[lints]\nworkspace=true\n[lints.rust]\nunused='deny'",
        "[lints.rust]\nunused='force-warn'",
        "[lints.rust]\nunused={priority=1}",
        "[lints.rust]\nunused={level='deny',priority=128}",
        "[lints.rust]\nunused={level='deny',priority=-129}",
        "[lints.rust]\nunused={level='deny',priority='high'}",
        "[lints.rust]\n'clippy::all'='deny'",
        "[lints.rust]\nunexpected_cfgs={level='deny',check-cfg='cfg(local)'}",
    ] {
        let manifest = format!("[package]\nname='app'\n{lints}");
        assert!(
            matches!(
                plan_from_saved_disk(&base_input(&manifest, "")),
                Err(CrabinaryError::Manifest { .. })
            ),
            "{lints}"
        );
    }
}

#[test]
fn binaries_in_macro_packages_use_target_flags_and_a_host_library()
-> Result<(), Box<dyn std::error::Error>> {
    let mut input = base_input(
        "[package]\nname='app'\nedition='2024'\n[lib]\nproc-macro=true\n\
         [dependencies]\nshared={path='shared'}\n[features]\ndefault=['enabled']\nenabled=[]\n\
         [profile.dev.build-override]\nopt-level=2",
        "",
    );
    input.files = &[
        "src/main.rs",
        "src/lib.rs",
        "tests/cli.rs",
        "shared/src/lib.rs",
    ];
    input.member_manifests = &[("shared/Cargo.toml", "[package]\nname='shared'")];
    input.config.env_rustflags = Some("--cfg=app_flag");
    input.options.explicit_target = true;
    input.options.targets = &[TargetSelection::Bin(Some("app"))];
    let declared = r#"cfg(feature, values("default", "enabled"))"#;
    for command in [PlanCommand::Check, PlanCommand::Build, PlanCommand::Run] {
        input.command = command;
        let plan = plan_from_saved_disk(&input)?;
        let bin = plan.units.last().ok_or("no binary")?;
        assert_eq!(plan.roots, [bin.unit_id]);
        assert_eq!(bin.kind, TargetKind::Bin);
        assert!(!bin.is_host);
        assert_flags(bin, &[], declared, &["--cfg=app_flag"]);
        assert!(bin.cfg.iter().any(|cfg| cfg == "app_flag"));
        assert_eq!(bin.profile.opt_level, 0);
        let mac = plan
            .units
            .iter()
            .find(|u| u.kind == TargetKind::ProcMacro)
            .ok_or("no macro")?;
        assert!(mac.is_host);
        assert_flags(mac, &[], declared, &[]);
        assert_eq!(mac.profile.opt_level, 2);
        assert_eq!(mac.features, ["default", "enabled"]);
        assert_eq!(bin.features, mac.features);
        assert!(bin.externs.iter().any(|ext| ext.unit_id == mac.unit_id));
        for (consumer, host) in [(mac, true), (bin, false)] {
            let dep = plan
                .units
                .iter()
                .find(|u| u.package_name == "shared" && u.is_host == host)
                .ok_or("no matching shared library")?;
            assert!(consumer.deps.contains(&dep.unit_id));
            assert_flags(
                dep,
                &[],
                NO_FEATURES,
                if host { &[] } else { &["--cfg=app_flag"] },
            );
        }
    }
    input.command = PlanCommand::Build;
    input.options.targets = &[];
    let defaults = plan_from_saved_disk(&input)?;
    assert_eq!(defaults.roots.len(), 2);
    assert!(
        defaults
            .units
            .iter()
            .any(|u| u.kind == TargetKind::Bin && !u.is_host)
    );
    input.command = PlanCommand::Test;
    input.options.targets = &[TargetSelection::Test(Some("cli"))];
    let tests = plan_from_saved_disk(&input)?;
    let cli = tests.units.last().ok_or("no selected integration test")?;
    assert_eq!(tests.roots, [cli.unit_id]);
    assert!(!cli.is_host && cli.is_test);
    assert_flags(cli, &[], declared, &["--cfg=app_flag"]);
    Ok(())
}

#[test]
fn inactive_edges_contribute_features_only_to_resolver_one_not_scheduled_units()
-> Result<(), CrabinaryError> {
    for (resolver, expected) in [
        ("1", &["build", "dev", "via_windows", "win"][..]),
        ("2", &[][..]),
        ("3", &[][..]),
    ] {
        let root = format!(
            "[workspace]\nresolver='{resolver}'\n[package]\nname='app'\n\
             [dependencies]\nshared={{path='shared'}}\n\
             [target.'cfg(windows)'.dependencies]\nshared={{path='shared',features=['win']}}\n\
             windows={{path='windows'}}\n\
             [dev-dependencies]\nshared={{path='shared',features=['dev']}}\n\
             [build-dependencies]\nshared={{path='shared',features=['build']}}"
        );
        let mut input = base_input(&root, "");
        input.files = &["src/lib.rs", "shared/src/lib.rs", "windows/src/lib.rs"];
        input.member_manifests = &[
            (
                "shared/Cargo.toml",
                "[package]\nname='shared'\n[features]\nwin=[]\nvia_windows=[]\ndev=[]\nbuild=[]",
            ),
            (
                "windows/Cargo.toml",
                "[package]\nname='windows'\n[dependencies]\nshared={path='../shared',features=['via_windows']}",
            ),
        ];
        let plan = plan_from_saved_disk(&input)?;
        assert_eq!(
            plan.units
                .iter()
                .map(|u| u.package_name.as_str())
                .collect::<Vec<_>>(),
            ["shared", "app"]
        );
        let shared = &plan.units[0];
        assert_eq!(shared.features, expected, "resolver {resolver}");
        assert_eq!(plan.units[1].deps, [shared.unit_id]);
    }
    Ok(())
}

#[test]
fn explicit_zero_profile_is_not_implicit_dev_optimization() -> Result<(), CrabinaryError> {
    let package = "[package]\nname='app'\nedition='2024'";
    let default = plan_from_saved_disk(&base_input(package, ""))?;
    let implicit = &default.units[0];
    assert!(matches!(
        implicit.codegen_path,
        CodegenPath::DevPolicy { .. }
    ));
    for (profile, command, name) in [
        ("[profile.dev]\nopt-level=0", PlanCommand::Build, None),
        (
            "[profile.dev.package.app]\nopt-level=0",
            PlanCommand::Check,
            None,
        ),
        ("[profile.test]\nopt-level=0", PlanCommand::Test, None),
        (
            "[profile.dev]\nopt-level=0\n[profile.local]\ninherits='dev'",
            PlanCommand::Check,
            Some("local"),
        ),
    ] {
        let manifest = format!("{package}\n{profile}");
        let mut input = base_input(&manifest, "");
        input.command = command;
        input.options.profile = name;
        let plan = plan_from_saved_disk(&input)?;
        assert_eq!(plan.command, command);
        for unit in &plan.units {
            assert_eq!(unit.profile.opt_level, 0);
            assert!(unit.profile.opt_level_explicit);
            assert_eq!(
                unit.codegen_path,
                CodegenPath::Reference(FallbackReason::UserOptLevelOverride)
            );
            assert_ne!(unit.config_id, implicit.config_id);
            assert_ne!(unit.unit_id, implicit.unit_id);
        }
    }
    Ok(())
}

#[test]
fn explicit_zero_build_and_wildcard_overrides_are_scoped_to_their_dependencies()
-> Result<(), CrabinaryError> {
    for (section, target_override) in [("build-override", false), ("package.'*'", true)] {
        let manifest = format!(
            "[package]\nname='app'\nedition='2024'\n[dependencies]\nshared={{path='shared'}}\n\
             [build-dependencies]\nshared={{path='shared'}}\n[profile.dev.{section}]\nopt-level=0"
        );
        let mut input = base_input(&manifest, "");
        input.files = &["src/lib.rs", "build.rs", "shared/src/lib.rs"];
        input.dependency_manifests = &[DependencyManifest {
            path: "shared/Cargo.toml",
            text: "[package]\nname='shared'",
            source: None,
        }];
        let plan = plan_from_saved_disk(&input)?;
        let mut hosts = HashSet::new();
        for unit in plan.units.iter().filter(|u| u.package_name == "shared") {
            hosts.insert(unit.is_host);
            if unit.is_host || target_override {
                assert_eq!(
                    unit.codegen_path,
                    CodegenPath::Reference(FallbackReason::UserOptLevelOverride)
                );
            } else {
                assert!(matches!(unit.codegen_path, CodegenPath::DevPolicy { .. }));
            }
        }
        assert_eq!(hosts, HashSet::from([false, true]));
    }
    Ok(())
}

#[test]
fn explicit_zero_codegen_flags_select_reference_before_identity() -> Result<(), CrabinaryError> {
    let mut input = base_input("[package]\nname='app'", "");
    let implicit = plan_from_saved_disk(&input)?;
    for flags in [
        "-Copt-level=0",
        "-C opt-level=0",
        "-Copt_level=0",
        "-C opt_level=0",
        "--codegen=opt-level=0",
        "--codegen opt-level=0",
        "--codegen=opt_level=0",
    ] {
        input.config.env_rustflags = Some(flags);
        let plan = plan_from_saved_disk(&input)?;
        let unit = &plan.units[0];
        assert_eq!(plan.fallback_reason, None, "{flags}");
        assert_eq!(
            unit.codegen_path,
            CodegenPath::Reference(FallbackReason::UserOptLevelOverride),
            "{flags}"
        );
        assert_ne!(unit.config_id, implicit.units[0].config_id);
        assert_ne!(unit.unit_id, implicit.units[0].unit_id);
    }
    Ok(())
}

#[test]
fn host_features_split_only_with_modern_resolvers() -> Result<(), Box<dyn std::error::Error>> {
    for (resolver, expected_host, expected_target) in [
        (
            "1",
            &["generator", "runtime"][..],
            &["generator", "runtime"][..],
        ),
        ("2", &["generator"][..], &["runtime"][..]),
        ("3", &["generator"][..], &["runtime"][..]),
    ] {
        let manifest = format!(
            "[workspace]\nresolver='{resolver}'\n[package]\nname='app'\nversion='1.0.0'\n[dependencies]\nshared={{path='shared',features=['runtime']}}\n[build-dependencies]\nshared={{path='shared',features=['generator']}}"
        );
        let mut input = base_input(&manifest, "");
        input.files = &["build.rs", "src/main.rs", "shared/src/lib.rs"];
        input.member_manifests = &[(
            "shared/Cargo.toml",
            "[package]\nname='shared'\nversion='1.0.0'\n[features]\ngenerator=[]\nruntime=[]",
        )];
        let plan = plan_from_saved_disk(&input)?;
        let mut shared = plan.units.iter().filter(|u| u.package_name == "shared");
        let host = shared.next().ok_or("no host library")?;
        let target = shared.next().ok_or("no target library")?;
        assert!(host.is_host && !target.is_host);
        assert_eq!(host.features, expected_host);
        assert_eq!(target.features, expected_target);
        assert_ne!(host.unit_id, target.unit_id);
    }
    Ok(())
}

fn assert_target_roots(plan: &BuildPlan, expected: &[(&str, UnitMode)]) {
    assert_eq!(plan.roots.len(), expected.len());
    for &(name, mode) in expected {
        assert!(
            plan.units.iter().any(|unit| {
                unit.target_name == name && unit.mode == mode && plan.roots.contains(&unit.unit_id)
            }),
            "missing {name} ({mode:?}) for {:?}",
            plan.command
        );
    }
}

#[test]
fn boundary_all_targets_preserve_the_union_of_enabled_harnesses() -> Result<(), CrabinaryError> {
    use UnitMode::{CustomHarness, Harness, Normal};

    let mut input = base_input(
        "[package]\nname='app'\nedition='2024'\n[lib]\ntest=false\ndoctest=false\nbench=true\n\
         [[bin]]\nname='worker'\nbench=false\n\
         [[test]]\nname='disabled'\ntest=false\n\
         [[bench]]\nname='manual'\nbench=false\n\
         [[bench]]\nname='timer'\nharness=false",
        "",
    );
    input.files = &[
        "src/lib.rs",
        "src/bin/worker.rs",
        "tests/disabled.rs",
        "benches/manual.rs",
        "benches/timer.rs",
        "examples/demo.rs",
    ];
    for command in [PlanCommand::Build, PlanCommand::Check, PlanCommand::Test] {
        input.command = command;
        input.options.targets = &[TargetSelection::Bench(None)];
        assert_target_roots(
            &plan_from_saved_disk(&input)?,
            &[("app", Harness), ("timer", CustomHarness)],
        );
        input.options.targets = &[TargetSelection::Test(None)];
        assert_target_roots(&plan_from_saved_disk(&input)?, &[("worker", Harness)]);
        input.options.targets = &[];
        if command == PlanCommand::Test {
            assert_target_roots(
                &plan_from_saved_disk(&input)?,
                &[("worker", Harness), ("demo", Normal)],
            );
            input.options.targets = &[TargetSelection::All];
            assert_target_roots(
                &plan_from_saved_disk(&input)?,
                &[
                    ("app", Harness),
                    ("worker", Harness),
                    ("demo", Harness),
                    ("timer", CustomHarness),
                ],
            );
        } else {
            assert_target_roots(
                &plan_from_saved_disk(&input)?,
                &[("app", Normal), ("worker", Normal)],
            );
            input.options.targets = &[TargetSelection::All];
            assert_target_roots(
                &plan_from_saved_disk(&input)?,
                &[
                    ("app", Normal),
                    ("app", Harness),
                    ("worker", Normal),
                    ("worker", Harness),
                    ("demo", Normal),
                    ("timer", CustomHarness),
                ],
            );
        }
    }
    Ok(())
}

#[test]
fn boundary_disabled_harnesses_leave_aggregate_builds_as_no_ops() -> Result<(), CrabinaryError> {
    let mut input = base_input("[package]\nname='app'\n[lib]\ntest=false\nbench=false", "");
    for command in [PlanCommand::Build, PlanCommand::Check] {
        input.command = command;
        input.options.targets = &[TargetSelection::All];
        assert_target_roots(&plan_from_saved_disk(&input)?, &[("app", UnitMode::Normal)]);
        for selector in [TargetSelection::Bench(None), TargetSelection::Test(None)] {
            let targets = [selector];
            let mut filtered = input;
            filtered.options.targets = &targets;
            let plan = plan_from_saved_disk(&filtered)?;
            assert_target_roots(&plan, &[]);
            assert_eq!(plan.units, []);
        }
    }
    Ok(())
}

#[test]
fn boundary_test_requirement_uses_the_renamed_target_dependency_not_the_build_feature()
-> Result<(), CrabinaryError> {
    for (features, enabled) in [("[]", false), ("['fast']", true)] {
        let manifest = format!(
            "[package]\nname='sample'\nedition='2024'\n\
             [dependencies]\nrenamed={{package='engine',path='engine',features={features}}}\n\
             [build-dependencies]\nrenamed={{package='engine',path='engine',features=['fast']}}\n\
             [[test]]\nname='it'\nrequired-features=['renamed/fast']"
        );
        let mut input = base_input(&manifest, "");
        input.command = PlanCommand::Test;
        input.files = &["src/lib.rs", "build.rs", "tests/it.rs", "engine/src/lib.rs"];
        input.member_manifests = &[(
            "engine/Cargo.toml",
            "[package]\nname='engine'\n[features]\nfast=[]",
        )];
        input.package_filter = &["sample"];
        let plan = plan_from_saved_disk(&input)?;
        assert_eq!(
            plan.units.iter().any(|unit| {
                unit.kind == TargetKind::IntegrationTest && plan.roots.contains(&unit.unit_id)
            }),
            enabled
        );
        input.options.targets = &[TargetSelection::Test(Some("it"))];
        if enabled {
            assert_target_roots(&plan_from_saved_disk(&input)?, &[("it", UnitMode::Harness)]);
        } else {
            assert!(matches!(
                plan_from_saved_disk(&input),
                Err(CrabinaryError::InvalidInput { .. })
            ));
        }
    }
    Ok(())
}

#[test]
fn boundary_optional_requirements_follow_activation_and_transitive_features()
-> Result<(), CrabinaryError> {
    let mut input = base_input(
        "[package]\nname='sample'\nedition='2024'\n\
         [dependencies]\nrenamed={package='engine',path='engine',optional=true}\n\
         [features]\nuse-engine=['dep:renamed']\nboost=['renamed?/turbo']\n\
         [[test]]\nname='it'\nrequired-features=['renamed/fast']",
        "",
    );
    input.files = &["src/lib.rs", "tests/it.rs", "engine/src/lib.rs"];
    input.package_filter = &["sample"];
    input.member_manifests = &[(
        "engine/Cargo.toml",
        "[package]\nname='engine'\n[features]\nturbo=['fast']\nfast=[]",
    )];
    input.command = PlanCommand::Check;
    input.options.targets = &[TargetSelection::Test(None)];
    for features in [&["boost"][..], &["use-engine"][..]] {
        input.features = features;
        assert_target_roots(
            &plan_from_saved_disk(&input)?,
            &[("sample", UnitMode::Harness)],
        );
    }
    input.features = &["boost", "use-engine"];
    assert_target_roots(
        &plan_from_saved_disk(&input)?,
        &[("sample", UnitMode::Harness), ("it", UnitMode::Harness)],
    );
    Ok(())
}

#[test]
fn contract_benches_select_enabled_targets_independently_of_tests() -> Result<(), CrabinaryError> {
    fn harnesses(plan: &BuildPlan) -> BTreeSet<&str> {
        plan.units
            .iter()
            .filter(|u| plan.roots.contains(&u.unit_id))
            .map(|u| {
                assert_eq!(u.mode, UnitMode::Harness);
                u.target_name.as_str()
            })
            .collect()
    }
    for (setting, include_lib) in [("", true), ("bench=true", true), ("bench=false", false)] {
        let manifest = format!(
            "[package]\nname='app'\nedition='2024'\n[lib]\n{setting}\n\
             [[bin]]\nname='worker'\ntest=false\n\
             [[bin]]\nname='other'\nbench=false\n\
             [[example]]\nname='sample'\nbench=true\n\
             [[test]]\nname='timed'\nbench=true\n\
             [[bench]]\nname='manual'\nbench=false\nharness=false"
        );
        let mut input = base_input(&manifest, "");
        input.files = &[
            "src/lib.rs",
            "src/bin/worker.rs",
            "src/bin/other.rs",
            "tests/timed.rs",
            "tests/ordinary.rs",
            "examples/sample.rs",
            "examples/demo.rs",
            "benches/speed.rs",
            "benches/manual.rs",
        ];
        input.command = PlanCommand::Test;
        input.options.targets = &[TargetSelection::Bench(None)];
        let benches = plan_from_saved_disk(&input)?;
        let mut expected = BTreeSet::from(["worker", "speed", "sample", "timed"]);
        if include_lib {
            expected.insert("app");
        }
        assert_eq!(harnesses(&benches), expected);
        input.options.targets = &[TargetSelection::Test(None)];
        assert_eq!(
            harnesses(&plan_from_saved_disk(&input)?),
            BTreeSet::from(["app", "other", "ordinary", "timed"])
        );
        input.options.targets = &[TargetSelection::Bench(Some("manual"))];
        let named = plan_from_saved_disk(&input)?;
        let manual = named
            .units
            .iter()
            .find(|u| u.target_name == "manual")
            .unwrap();
        assert_eq!(manual.mode, UnitMode::CustomHarness);
        assert_eq!(named.roots, [manual.unit_id]);
        input.options.targets = &[TargetSelection::Bench(Some("worker"))];
        assert!(plan_from_saved_disk(&input).is_err());
    }
    Ok(())
}

#[test]
fn contract_benches_skip_disabled_libraries_even_without_other_targets()
-> Result<(), CrabinaryError> {
    let mut input = base_input("[package]\nname='app'\n[lib]\nbench=false", "");
    input.command = PlanCommand::Test;
    input.options.targets = &[TargetSelection::Bench(None)];
    let plan = plan_from_saved_disk(&input)?;
    assert_eq!(plan.roots, []);
    assert_eq!(plan.units, []);
    Ok(())
}

#[test]
fn contract_harness_builds_unwind_through_dependencies_before_user_flags()
-> Result<(), CrabinaryError> {
    let mut input = base_input(
        "[package]\nname='app'\nedition='2024'\n[dependencies]\nmid={path='mid'}\n\
         [dev-dependencies]\nhelper={path='helper'}\n[profile.dev]\npanic='abort'\n\
         [profile.release]\npanic='abort'",
        "",
    );
    input.files = &[
        "src/lib.rs",
        "tests/it.rs",
        "benches/speed.rs",
        "mid/src/lib.rs",
        "leaf/src/lib.rs",
        "helper/src/lib.rs",
    ];
    input.package_filter = &["app"];
    input.member_manifests = &[
        (
            "mid/Cargo.toml",
            "[package]\nname='mid'\n[dependencies]\nleaf={path='../leaf'}",
        ),
        ("leaf/Cargo.toml", "[package]\nname='leaf'"),
        ("helper/Cargo.toml", "[package]\nname='helper'"),
    ];
    for (command, release) in [
        (PlanCommand::Build, false),
        (PlanCommand::Build, true),
        (PlanCommand::Check, false),
        (PlanCommand::Check, true),
    ] {
        input.command = command;
        input.release = release;
        input.options.targets = &[TargetSelection::Lib];
        let ordinary = plan_from_saved_disk(&input)?;
        assert!(
            ordinary
                .units
                .iter()
                .all(|u| u.profile.panic == PanicStrategy::Abort)
        );
        for selector in [
            TargetSelection::Test(Some("it")),
            TargetSelection::Bench(Some("speed")),
        ] {
            let targets = [selector];
            let mut harness = input;
            harness.options.targets = &targets;
            let plan = plan_from_saved_disk(&harness)?;
            assert_eq!(
                plan.units
                    .iter()
                    .map(|u| u.package_name.as_str())
                    .collect::<BTreeSet<_>>(),
                BTreeSet::from(["app", "mid", "leaf", "helper"])
            );
            for unit in &plan.units {
                assert_eq!(
                    unit.profile.panic,
                    PanicStrategy::Unwind,
                    "{}",
                    unit.target_name
                );
                assert_eq!(
                    unit.profile.profile_name,
                    if release { "release" } else { "dev" }
                );
            }
            harness.config.env_rustflags = Some("-Cpanic=abort");
            let explicit = plan_from_saved_disk(&harness)?;
            assert_ne!(explicit.roots, plan.roots);
            for unit in &explicit.units {
                assert_eq!(unit.profile.panic, PanicStrategy::Abort);
                assert!(unit.rustflags.iter().any(|arg| arg == "-Cpanic=abort"));
            }
        }
    }
    Ok(())
}

#[test]
fn contract_mixed_roots_do_not_share_incompatible_panic_strategies() -> Result<(), CrabinaryError> {
    let mut input = base_input("[package]\nname='app'\n[profile.dev]\npanic='abort'", "");
    input.files = &["src/lib.rs", "tests/it.rs"];
    let lib = TargetSelection::Lib;
    let it = TargetSelection::Test(Some("it"));
    for targets in [[lib, it], [it, lib]] {
        let mut mixed = input;
        mixed.options.targets = &targets;
        let plan = plan_from_saved_disk(&mixed)?;
        let ordinary = plan
            .units
            .iter()
            .find(|u| u.kind == TargetKind::Lib && plan.roots.contains(&u.unit_id))
            .unwrap();
        let test = plan
            .units
            .iter()
            .find(|u| u.kind == TargetKind::IntegrationTest)
            .unwrap();
        let linked = plan
            .units
            .iter()
            .find(|u| u.unit_id == test.externs[0].unit_id)
            .unwrap();
        assert_eq!(ordinary.profile.panic, PanicStrategy::Abort);
        assert_eq!(linked.profile.panic, PanicStrategy::Unwind);
        assert_eq!(linked.mode, UnitMode::Normal);
        assert_ne!(ordinary.unit_id, linked.unit_id);
        assert_ne!(ordinary.config_id, linked.config_id);
    }
    Ok(())
}

#[test]
fn contract_shared_generators_have_one_owner_per_effective_output() -> Result<(), CrabinaryError> {
    for (explicit_target, features, count) in [
        (false, "", 1),
        (true, "", 2),
        (false, ",features=['runtime']", 2),
    ] {
        let manifest = format!(
            "[package]\nname='app'\nedition='2024'\n[profile.dev]\ndebug=0\n\
             [dependencies]\nshared={{path='shared'{features}}}\n\
             [build-dependencies]\nshared={{path='shared'}}"
        );
        let mut input = base_input(&manifest, "");
        input.package_filter = &["app"];
        input.files = &[
            "src/lib.rs",
            "build.rs",
            "shared/build.rs",
            "shared/src/lib.rs",
        ];
        input.member_manifests = &[(
            "shared/Cargo.toml",
            "[package]\nname='shared'\n[features]\nruntime=[]",
        )];
        input.options.explicit_target = explicit_target;
        let plan = plan_from_saved_disk(&input)?;
        let mut ids = HashSet::new();
        let mut outputs = HashSet::new();
        let mut shared_scripts = Vec::new();
        let mut roles = HashSet::new();
        for unit in &plan.units {
            assert!(unit.deps.iter().all(|id| ids.contains(id)));
            assert!(
                ids.insert(unit.unit_id),
                "duplicate producer for {}",
                unit.target_name
            );
            if unit.kind == TargetKind::BuildScript {
                assert_ne!(unit.out_dir_rel, "");
                assert!(outputs.insert(&unit.out_dir_rel));
            }
            if unit.package_name != "shared" {
                continue;
            }
            if unit.kind == TargetKind::BuildScript {
                shared_scripts.push(unit);
            } else {
                roles.insert(unit.is_host);
                let owner = shared_scripts
                    .iter()
                    .find(|script| script.out_dir_rel == unit.out_dir_rel)
                    .unwrap();
                assert_eq!(unit.deps, [owner.unit_id]);
                assert_eq!(owner.features, unit.features);
            }
        }
        assert_eq!(roles, HashSet::from([true, false]));
        assert_eq!(shared_scripts.len(), count);
    }
    Ok(())
}

#[test]
fn target_filter_does_not_make_a_test_harness_out_of_a_build()
-> Result<(), Box<dyn std::error::Error>> {
    let mut input = base_input(
        "[package]\nname='app'\nversion='1.0.0'\nedition='2024'\n[dev-dependencies]\nhelper={path='helper'}",
        "",
    );
    input.files = &[
        "src/lib.rs",
        "src/main.rs",
        "tests/integration.rs",
        "helper/src/lib.rs",
        "examples/demo.rs",
    ];
    input.member_manifests = &[(
        "helper/Cargo.toml",
        "[package]\nname='helper'\nversion='1.0.0'",
    )];
    input.options.targets = &[TargetSelection::Test(Some("integration"))];
    let plan = plan_from_saved_disk(&input)?;
    let integration = plan.units.last().ok_or("missing integration")?;
    assert_eq!(integration.mode, UnitMode::Harness);
    assert_eq!(
        integration
            .externs
            .iter()
            .map(|ext| ext.name.as_str())
            .collect::<Vec<_>>(),
        ["app", "helper"]
    );
    assert_eq!(plan.roots, [integration.unit_id]);
    input.options.targets = &[TargetSelection::Example(Some("demo"))];
    let example = plan_from_saved_disk(&input)?;
    assert_eq!(
        example.units.last().ok_or("no example")?.mode,
        UnitMode::Normal
    );
    assert!(example.units.iter().any(|u| u.package_name == "helper"));
    input.options.targets = &[TargetSelection::Lib];
    assert!(
        plan_from_saved_disk(&input)?
            .units
            .iter()
            .all(|u| u.package_name == "app")
    );
    Ok(())
}

#[test]
fn dependency_only_generators_precede_every_consumer() -> Result<(), Box<dyn std::error::Error>> {
    let mut input = base_input(
        "[package]\nname='app'\nversion='1.0.0'\n[dependencies]\nchild={path='child'}",
        "",
    );
    input.files = &[
        "src/lib.rs",
        "tool/src/lib.rs",
        "child/src/lib.rs",
        "child/generate.rs",
    ];
    input.member_manifests = &[
        (
            "child/Cargo.toml",
            "[package]\nname='child'\nversion='1.0.0'\nbuild='generate.rs'\n[build-dependencies]\ntool={path='../tool'}",
        ),
        ("tool/Cargo.toml", "[package]\nname='tool'\nversion='1.0.0'"),
    ];
    input.package_filter = &["app"];
    let plan = plan_from_saved_disk(&input)?;
    let paths: Vec<_> = plan.units.iter().map(|u| u.crate_root.as_path()).collect();
    assert_eq!(
        paths,
        [
            Path::new("tool/src/lib.rs"),
            Path::new("child/generate.rs"),
            Path::new("child/src/lib.rs"),
            Path::new("src/lib.rs")
        ]
    );
    for pair in plan.units.windows(2) {
        assert_eq!(pair[1].deps, [pair[0].unit_id]);
    }
    assert!(plan.units[0].is_host);
    assert_eq!(plan.units[1].out_dir_rel, plan.units[2].out_dir_rel);
    Ok(())
}

#[test]
fn inherited_defaults_follow_the_member_edition_and_preserve_additive_features()
-> Result<(), Box<dyn std::error::Error>> {
    let off = ",default-features=false";
    let on = ",default-features=true";
    for (edition, workspace, member, defaults) in [
        ("", "", off, true),
        ("edition='2018'", on, off, true),
        ("edition='2021'", "", off, true),
        ("edition='2021'", off, off, false),
        ("edition='2021'", off, on, true),
        ("edition='2024'", "", off, false),
        ("edition.workspace=true", on, off, false),
        ("edition.workspace=true", off, "", false),
        ("edition.workspace=true", off, on, true),
    ] {
        let root = format!(
            "[workspace]\nmembers=['app','leaf']\nresolver='3'\n\
            [workspace.package]\nedition='2024'\n[workspace.dependencies]\n\
            leaf={{path='leaf',features=['base']{workspace}}}"
        );
        let app = format!(
            "[package]\nname='app'\n{edition}\n[dependencies]\n\
            leaf={{workspace=true,features=['extra']{member}}}"
        );
        let mut input = base_input(&root, "");
        let items = &[
            ("app/Cargo.toml", app.as_str()),
            (
                "leaf/Cargo.toml",
                "[package]\nname='leaf'\nedition='2024'\n[features]\ndefault=['on']\non=[]\nbase=[]\nextra=[]",
            ),
        ];
        input.member_manifests = items;
        input.files = &["app/src/lib.rs", "leaf/src/lib.rs"];
        input.package_filter = &["app"];
        let plan = plan_from_saved_disk(&input)?;
        let leaf = plan
            .units
            .iter()
            .find(|u| u.package_name == "leaf")
            .ok_or("missing leaf")?;
        let expected: &[&str] = if defaults {
            &["base", "default", "extra", "on"]
        } else {
            &["base", "extra"]
        };
        assert_eq!(
            leaf.features, expected,
            "{edition}; workspace{workspace}; member{member}"
        );
    }
    Ok(())
}

#[test]
fn features_reach_a_fixed_point_across_diamond_edges() -> Result<(), Box<dyn std::error::Error>> {
    let mut input = base_input(
        "[workspace]\nresolver='3'\nmembers=['left','right','shared','leaf']\n[workspace.dependencies]\nshared={path='shared',default-features=false,features=['base']}",
        "",
    );
    input.files = &[
        "left/src/lib.rs",
        "right/src/lib.rs",
        "shared/src/lib.rs",
        "leaf/src/lib.rs",
    ];
    input.member_manifests = &[
        (
            "left/Cargo.toml",
            "[package]\nname='left'\nversion='1.0.0'\n[dependencies]\nshared={workspace=true,features=['a']}",
        ),
        (
            "right/Cargo.toml",
            "[package]\nname='right'\nversion='1.0.0'\n[dependencies]\nshared={workspace=true,features=['b']}",
        ),
        (
            "shared/Cargo.toml",
            "[package]\nname='shared'\nversion='1.0.0'\n[features]\nbase=[]\ndefault=[]\na=['leaf?/fast']\nb=['dep:leaf']\n[dependencies]\nleaf={path='../leaf',optional=true}",
        ),
        (
            "leaf/Cargo.toml",
            "[package]\nname='leaf'\nversion='1.0.0'\n[features]\nfast=[]",
        ),
    ];
    for roots in [&["left", "right"], &["right", "left"]] {
        input.package_filter = roots;
        let plan = plan_from_saved_disk(&input)?;
        let shared = plan
            .units
            .iter()
            .find(|u| u.package_name == "shared")
            .ok_or("missing shared")?;
        assert_eq!(shared.features, ["a", "b", "base"]);
        let leaf = plan
            .units
            .iter()
            .find(|u| u.package_name == "leaf")
            .ok_or("missing leaf")?;
        assert_eq!(leaf.features, ["fast"]);
        assert_eq!(shared.deps, [leaf.unit_id]);
        assert_eq!(plan.units.len(), 4);
    }
    input.package_filter = &["left"];
    let plan = plan_from_saved_disk(&input)?;
    assert!(!plan.units.iter().any(|u| u.package_name == "leaf"));
    Ok(())
}

#[test]
fn missing_manifests_and_non_library_edges_cannot_disappear() {
    let mut input = base_input(
        "[package]\nname='app'\nversion='1.0.0'\n[dependencies]\nother={path='other'}",
        "",
    );
    input.files = &["src/lib.rs", "other/src/main.rs"];
    assert!(plan_from_saved_disk(&input).is_err());
    input.member_manifests = &[(
        "other/Cargo.toml",
        "[package]\nname='other'\nversion='1.0.0'\n[[bin]]\nname='other'\npath='src/main.rs'",
    )];
    assert!(plan_from_saved_disk(&input).is_err());
}

#[test]
fn aliases_bind_distinct_versions_from_the_owners_lock_edges()
-> Result<(), Box<dyn std::error::Error>> {
    let mut input = base_input(
        "[package]\nname='app'\nversion='1.0.0'\n[dependencies]\nold={package='api',version='1'}\nnew={package='api',version='2'}",
        "version=4\n[[package]]\nname='app'\nversion='1.0.0'\ndependencies=['api 1.2.1','api 2.0.0']\n[[package]]\nname='api'\nversion='1.2.1'\nsource='registry+https://a'\n[[package]]\nname='api'\nversion='2.0.0'\nsource='registry+https://a'",
    );
    input.config.registries = &[("crates-io", "registry+https://a")];
    input.files = &["src/lib.rs", "/pkg/v1/older.rs", "/pkg/v2/newer.rs"];
    input.dependency_manifests = &[
        DependencyManifest {
            path: "/pkg/v1/Cargo.toml",
            text: "[package]\nname='api'\nversion='1.2.1'\nedition='2018'\n[lib]\npath='older.rs'",
            source: Some("registry+https://a"),
        },
        DependencyManifest {
            path: "/pkg/v2/Cargo.toml",
            text: "[package]\nname='api'\nversion='2.0.0'\nedition='2024'\n[lib]\npath='newer.rs'",
            source: Some("registry+https://a"),
        },
    ];
    let plan = plan_from_saved_disk(&input)?;
    let versions: BTreeSet<_> = plan
        .units
        .iter()
        .filter(|u| u.package_name == "api")
        .map(|u| u.package_version.as_str())
        .collect();
    assert_eq!(versions, BTreeSet::from(["1.2.1", "2.0.0"]));
    assert_ne!(plan.units[0].unit_id, plan.units[1].unit_id);
    assert_eq!(plan.units[0].edition, "2018");
    assert_eq!(plan.units[1].edition, "2024");
    let app = &plan.units[2];
    assert_eq!(app.externs[0].name, "old");
    assert_eq!(app.externs[1].name, "new");
    assert_eq!(app.externs[0].crate_root, Path::new("/pkg/v1/older.rs"));
    assert_eq!(app.externs[1].crate_root, Path::new("/pkg/v2/newer.rs"));
    input.dependency_manifests = &[];
    assert!(plan_from_saved_disk(&input).is_err());
    Ok(())
}

const GENERATOR_PROFILES: &str = "[package]\nname='app'\nedition='2024'\n\
    [profile.ci]\ninherits='dev'\n[profile.ci_again]\ninherits='ci'\n\
    [profile.deploy-fast]\ninherits='release'";

#[test]
fn generated_outputs_use_selected_directories_but_inherit_profile_env()
-> Result<(), Box<dyn std::error::Error>> {
    let mut input = base_input(GENERATOR_PROFILES, "");
    input.files = &["build.rs", "src/lib.rs"];
    for (name, directory, profile) in [
        ("ci", "ci", "debug"),
        ("ci_again", "ci_again", "debug"),
        ("deploy-fast", "deploy-fast", "release"),
        ("dev", "debug", "debug"),
        ("test", "debug", "debug"),
        ("release", "release", "release"),
        ("bench", "release", "release"),
    ] {
        input.options.profile = Some(name);
        let plan = plan_from_saved_disk(&input)?;
        let [script, lib] = plan.units.as_slice() else {
            return Err("expected one generator and its library".into());
        };
        let env = script.script_env.as_ref().ok_or("missing script env")?;
        assert_eq!(env.profile, profile);
        assert_eq!(lib.out_dir_rel, script.out_dir_rel);
        let components: Vec<_> = script.out_dir_rel.split('/').collect();
        assert!(
            matches!(components.as_slice(), [dir, "build", "app", id, "out"]
                if *dir == directory && !id.is_empty()),
            "{name}: {}",
            script.out_dir_rel
        );
    }
    Ok(())
}

#[test]
fn generated_outputs_distinguish_profile_names_only_when_observable() -> Result<(), CrabinaryError>
{
    for (first, second, distinct) in [
        ("dev", "ci", true),
        ("ci", "ci_again", true),
        ("release", "deploy-fast", true),
        ("dev", "test", false),
        ("release", "bench", false),
    ] {
        let mut input = base_input(GENERATOR_PROFILES, "");
        for script in [false, true] {
            if script {
                input.files = &["build.rs", "src/lib.rs"];
            }
            input.options.profile = Some(first);
            let before = plan_from_saved_disk(&input)?;
            input.options.profile = Some(second);
            let after = plan_from_saved_disk(&input)?;
            assert_eq!(before.roots != after.roots, script && distinct);
            if script {
                let a = &before.units[0];
                let b = &after.units[0];
                assert_eq!(a.unit_id != b.unit_id, distinct);
                assert_eq!(a.out_dir_rel != b.out_dir_rel, distinct);
            }
        }
    }
    Ok(())
}

#[test]
fn generated_outputs_use_the_target_of_the_consumer_not_the_script_compiler()
-> Result<(), Box<dyn std::error::Error>> {
    let mut input = base_input(
        "[package]\nname='app'\nedition='2024'\n[build-dependencies]\nhelper={path='helper'}",
        "",
    );
    input.member_manifests = &[("helper/Cargo.toml", "[package]\nname='helper'")];
    input.files = &[
        "src/lib.rs",
        "build.rs",
        "helper/src/lib.rs",
        "helper/build.rs",
    ];
    input.package_filter = &["app"];
    let native = plan_from_saved_disk(&input)?;
    for (target, explicit) in [
        (NATIVE_LINUX_X86_64, true),
        ("thumbv8m.main-none-eabi", false),
    ] {
        input.target_triple = target;
        input.options.explicit_target = explicit;
        let plan = plan_from_saved_disk(&input)?;
        let [host_script, helper, script, app] = plan.units.as_slice() else {
            return Err("missing host or target generator".into());
        };
        assert!(host_script.out_dir_rel.starts_with("debug/build/"));
        assert_eq!(helper.out_dir_rel, host_script.out_dir_rel);
        assert_eq!(script.triple, NATIVE_LINUX_X86_64);
        assert_eq!(
            script
                .script_env
                .as_ref()
                .ok_or("missing script env")?
                .target,
            target
        );
        assert!(
            script
                .out_dir_rel
                .starts_with(&format!("{target}/debug/build/"))
        );
        assert_eq!(app.out_dir_rel, script.out_dir_rel);
        assert_ne!(native.roots, plan.roots);
    }
    Ok(())
}

#[test]
fn generated_outputs_reject_invalid_profile_components_in_each_source() {
    let package = "[package]\nname='app'";
    for name in [
        "../ci",
        "/ci",
        "nested/ci",
        "nested\\ci",
        ".",
        "..",
        "",
        "ci fast",
        "ci.bad",
    ] {
        let profile = format!("[profile.'{name}']\ninherits='dev'");
        let manifest = format!("{package}\n{profile}");
        let config = [("config.toml", profile.as_str())];
        for (text, configs, file) in [
            (manifest.as_str(), &[][..], "Cargo.toml"),
            (package, &config[..], "config.toml"),
        ] {
            let mut input = base_input(text, "");
            input.files = &["build.rs", "src/lib.rs"];
            input.config.config_tomls = configs;
            input.options.profile = Some(name);
            assert!(
                matches!(
                    plan_from_saved_disk(&input),
                    Err(CrabinaryError::Manifest { path, .. }) if path == Path::new(file)
                ),
                "{file} profile {name:?}"
            );
        }
    }
}

#[test]
fn generated_outputs_reject_target_paths_instead_of_triples() {
    let mut input = base_input(GENERATOR_PROFILES, "");
    input.files = &["build.rs", "src/lib.rs"];
    input.options.explicit_target = true;
    for target in [
        "../cross",
        "/absolute",
        ".",
        "..",
        "",
        "a\\b",
        "C:target",
        "a\0b",
    ] {
        input.target_triple = target;
        assert!(
            matches!(
                plan_from_saved_disk(&input),
                Err(CrabinaryError::InvalidInput { .. })
            ),
            "{target:?}"
        );
    }
}

#[test]
fn build_profile_overrides_do_not_leak_to_tests() -> Result<(), Box<dyn std::error::Error>> {
    let mut input = base_input(
        "[package]\nname='app'\nversion='1.0.0'\nbuild='build.rs'\n[profile.dev]\npanic='abort'\n[profile.dev.build-override]\nopt-level=2\ndebug=false",
        "",
    );
    input.files = &["src/lib.rs", "build.rs"];
    input.command = PlanCommand::Test;
    let plan = plan_from_saved_disk(&input)?;
    let script = plan
        .units
        .iter()
        .find(|u| u.is_host)
        .ok_or("missing generator")?;
    assert_eq!(script.profile.opt_level, 2);
    assert_eq!(script.profile.debug, 0);
    let test = plan
        .units
        .iter()
        .find(|u| u.is_test)
        .ok_or("missing unit test")?;
    assert_eq!(test.profile.panic, PanicStrategy::Unwind);
    assert_eq!(test.profile.opt_level, 0);
    assert_eq!(test.profile.debug, 2);
    Ok(())
}

#[test]
fn unselected_optional_and_inactive_target_edges_are_not_compiled()
-> Result<(), Box<dyn std::error::Error>> {
    let mut input = base_input(
        "[package]\nname='app'\nversion='1.0.0'\nedition='2024'\n[dependencies]\nunused={path='other',optional=true}\n[target.'cfg(unix)'.dependencies]\nactive={path='active'}\n[target.'cfg(windows)'.dependencies]\nabsent='9'",
        "",
    );
    input.files = &["src/lib.rs", "other/src/lib.rs", "active/src/lib.rs"];
    input.package_filter = &["app"];
    input.member_manifests = &[
        (
            "other/Cargo.toml",
            "[package]\nname='unused'\nversion='1.0.0'",
        ),
        (
            "active/Cargo.toml",
            "[package]\nname='active'\nversion='1.0.0'",
        ),
    ];
    let plan = plan_from_saved_disk(&input)?;
    assert_eq!(
        plan.units
            .iter()
            .map(|u| u.package_name.as_str())
            .collect::<Vec<_>>(),
        ["active", "app"]
    );
    Ok(())
}

#[test]
fn no_target_evidence_cannot_fabricate_a_library() {
    let mut input = base_input("[package]\nname='app'\nversion='1.0.0'", "");
    input.files = &[];
    assert!(plan_from_saved_disk(&input).is_err());
}

#[test]
fn feature_cfg_changes_configuration_but_not_unrelated_units()
-> Result<(), Box<dyn std::error::Error>> {
    let mut input = base_input(
        "[package]\nname='app'\nversion='1.0.0'\n[features]\nfast=[]",
        "",
    );
    let plain = plan_from_saved_disk(&input)?;
    input.features = &["fast"];
    let fast = plan_from_saved_disk(&input)?;
    assert_ne!(plain.units[0].config_id, fast.units[0].config_id);
    assert_eq!(fast, plan_from_saved_disk(&input)?);
    input.features = &["unknown"];
    assert!(plan_from_saved_disk(&input).is_err());
    Ok(())
}

#[test]
fn discovers_only_real_targets_and_honors_named_test_scope()
-> Result<(), Box<dyn std::error::Error>> {
    let mut input = base_input(
        "[package]\nname='my-app'\nversion='1.0.0'\nedition='2024'\n[[test]]\nname='custom'\nharness=false\n[[bin]]\nname='extra'\nrequired-features=['gated']\n[features]\ngated=[]",
        "",
    );
    input.files = &[
        "src/main.rs",
        "src/bin/extra.rs",
        "src/bin/another/main.rs",
        "tests/custom.rs",
        "tests/ordinary/main.rs",
        "tests/common/mod.rs",
        "examples/hello.rs",
        "build.rs",
    ];
    input.command = PlanCommand::Test;
    input.options.test_args = &["prefix", "--ignored"];
    input.options.no_fail_fast = true;
    input.options.targets = &[TargetSelection::Test(Some("custom"))];
    let plan = plan_from_saved_disk(&input)?;
    let custom = plan.units.last().ok_or("missing custom test")?;
    assert_eq!(plan.roots, [custom.unit_id]);
    assert_eq!(plan.test_args, ["prefix", "--ignored"]);
    assert!(plan.no_fail_fast);
    assert_eq!(custom.mode, UnitMode::CustomHarness);
    assert_eq!(custom.crate_root, Path::new("tests/custom.rs"));
    assert!(custom.cfg.iter().any(|cfg| cfg == "test"));
    assert_eq!(custom.deps.len(), 3);
    assert!(plan.units.iter().all(|u| matches!(
        u.target_name.as_str(),
        "my-app" | "another" | "custom" | "build-script-build"
    )));
    input.options.targets = &[];
    let all = plan_from_saved_disk(&input)?;
    assert!(
        all.units
            .iter()
            .any(|u| u.kind == TargetKind::Example && u.mode == UnitMode::Normal)
    );
    assert!(
        all.units
            .iter()
            .any(|u| u.target_name == "ordinary" && u.mode == UnitMode::Harness)
    );
    input.command = PlanCommand::Run;
    input.options = PlanOptions::default();
    assert!(plan_from_saved_disk(&input).is_err());
    input.options.targets = &[TargetSelection::Bin(Some("extra"))];
    assert!(plan_from_saved_disk(&input).is_err());
    input.features = &["gated"];
    let run = plan_from_saved_disk(&input)?;
    assert_eq!(
        run.units.last().ok_or("missing binary")?.crate_root,
        Path::new("src/bin/extra.rs")
    );
    Ok(())
}

#[test]
fn rustflags_cfg_changes_config_id() -> Result<(), Box<dyn std::error::Error>> {
    let mut input = base_input(
        "[package]\nname='app'\nversion='1.0.0'\n[profile.dev]\nopt-level=1",
        "",
    );
    input.files = &["build.rs", "src/main.rs"];
    input.config.env_rustflags = Some("--cfg mode=\"fast\" -Cpanic=abort -C panic=unwind");
    let first = plan_from_saved_disk(&input)?;
    let app = &first.units[1];
    assert_eq!(app.cfg, ["mode=\"fast\""]);
    assert_eq!(app.profile.panic, PanicStrategy::Unwind);
    assert_eq!(
        first.units[0]
            .script_env
            .as_ref()
            .ok_or("no script env")?
            .opt_level,
        "1"
    );
    input.config.env_cargo_encoded_rustflags = Some("--cfg\u{1f}mode=\"slow\"");
    input.options.explicit_target = true;
    let second = plan_from_saved_disk(&input)?;
    assert_ne!(app.config_id, second.units[1].config_id);
    assert_flags(&second.units[0], &[], NO_FEATURES, &[]);
    assert_eq!(
        second.units[0]
            .script_env
            .as_ref()
            .ok_or("no script env")?
            .rustflags,
        ["--cfg", "mode=\"slow\""]
    );
    Ok(())
}

#[test]
fn distinguishes_lto_false_from_off() -> Result<(), Box<dyn std::error::Error>> {
    let m_false = "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[profile.dev]\nlto = false\n";
    let m_off = "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[profile.dev]\nlto = \"off\"\n";

    let plan_false = plan_from_saved_disk(&base_input(m_false, ""))?;
    let plan_off = plan_from_saved_disk(&base_input(m_off, ""))?;

    let u_false = &plan_false.units[0];
    let u_off = &plan_off.units[0];
    assert_eq!(u_false.profile.lto, LtoMode::BoolFalse);
    assert_eq!(u_off.profile.lto, LtoMode::Off);
    assert_ne!(u_false.config_id, u_off.config_id);
    assert_ne!(u_false.unit_id, u_off.unit_id);
    assert!(matches!(
        u_false.codegen_path,
        CodegenPath::DevPolicy { .. }
    ));
    assert_eq!(
        u_off.codegen_path,
        CodegenPath::Reference(FallbackReason::ExplicitLto)
    );
    Ok(())
}

#[test]
fn dev_policy_env_overrides_toml_and_rejects_invalid() -> Result<(), Box<dyn std::error::Error>> {
    let manifest = "[package]\nname = \"app\"\nversion = \"0.1.0\"\n";

    let plan_default = plan_from_saved_disk(&base_input(manifest, ""))?;
    assert_eq!(plan_default.dev_policy, DevPolicyVersion::V1);
    assert!(matches!(
        plan_default.units[0].codegen_path,
        CodegenPath::DevPolicy {
            version: DevPolicyVersion::V1,
            ..
        }
    ));

    let mut with_toml = base_input(manifest, "");
    with_toml.config.crabinary_toml = Some("[dev-policy]\nversion = 0\n");
    let plan_toml = plan_from_saved_disk(&with_toml)?;
    assert_eq!(plan_toml.dev_policy, DevPolicyVersion::DISABLED);
    assert_eq!(
        plan_toml.units[0].codegen_path,
        CodegenPath::Reference(FallbackReason::PolicyDisabled)
    );

    let mut env_override = with_toml;
    env_override.config.env_crabinary_dev_policy = Some("1");
    let plan_env = plan_from_saved_disk(&env_override)?;
    assert_eq!(plan_env.dev_policy, DevPolicyVersion::V1);
    assert_ne!(plan_env.units[0].config_id, plan_toml.units[0].config_id);
    assert_ne!(plan_env.units[0].unit_id, plan_toml.units[0].unit_id);

    let mut bad_env = base_input(manifest, "");
    bad_env.config.env_crabinary_dev_policy = Some("invalid-v9");
    assert!(matches!(
        plan_from_saved_disk(&bad_env),
        Err(CrabinaryError::InvalidInput { .. })
    ));

    let mut bad_toml = base_input(manifest, "");
    bad_toml.config.crabinary_toml = Some("[dev-policy]\nversion = 99\n");
    assert!(matches!(
        plan_from_saved_disk(&bad_toml),
        Err(CrabinaryError::Manifest { .. })
    ));
    Ok(())
}

#[test]
fn unclassified_flag_forces_fallback() -> Result<(), Box<dyn std::error::Error>> {
    let manifest = "[package]\nname = \"app\"\nversion = \"0.1.0\"\n";
    let mut input = base_input(manifest, "");
    input.config.env_rustflags = Some("--unknown-experimental-flag");
    let plan = plan_from_saved_disk(&input)?;
    assert_eq!(plan.fallback_reason, Some(FallbackReason::UnclassifiedFlag));
    assert_eq!(
        plan.units[0].codegen_path,
        CodegenPath::Reference(FallbackReason::UnclassifiedFlag)
    );
    assert!(
        plan.settings_audit
            .iter()
            .any(|e| e.classification.is_none())
    );
    Ok(())
}

#[test]
fn never_merges_lib_and_test_units() -> Result<(), Box<dyn std::error::Error>> {
    let manifest = r#"
[package]
name = "demo"
version = "0.1.0"
edition = "2024"

[lib]
path = "src/lib.rs"

[[bin]]
name = "demo"
path = "src/lib.rs"
"#;
    let mut input = base_input(manifest, "");
    input.files = &["src/lib.rs", "tests/cli.rs"];
    input.command = PlanCommand::Test;
    let plan = plan_from_saved_disk(&input)?;

    let ids: HashSet<UnitId> = plan
        .units
        .iter()
        .filter(|u| u.crate_root == Path::new("src/lib.rs") && u.mode != UnitMode::DocTest)
        .map(|u| u.unit_id)
        .collect();
    assert_eq!(ids.len(), 4);
    assert!(
        plan.units
            .iter()
            .any(|u| u.kind == TargetKind::IntegrationTest && u.mode == UnitMode::Harness)
    );
    assert!(
        plan.units
            .iter()
            .any(|u| u.kind == TargetKind::Lib && u.mode == UnitMode::DocTest)
    );
    Ok(())
}

#[test]
fn resolves_workspace_members_lockfile_and_rustflags_precedence()
-> Result<(), Box<dyn std::error::Error>> {
    let root_toml = r#"
[workspace]
members = ["crates/app", "crates/core"]

[workspace.package]
version = "0.2.0"
edition = "2024"

[workspace.dependencies]
corelib = { path = "crates/core" }
"#;
    let app_toml = r#"
[package]
name = "app"
version.workspace = true
edition.workspace = true
build = "build.rs"

[dependencies]
corelib = { workspace = true, package = "corelib" }
ext = "1.0.0"
"#;
    let core_toml = r#"
[package]
name = "corelib"
version.workspace = true
edition.workspace = true
"#;
    let lock = r#"
version = 4
[[package]]
name = "app"
version = "0.2.0"
dependencies = ["corelib", "ext"]
[[package]]
name = "corelib"
version = "0.2.0"
[[package]]
name = "ext"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
"#;
    let cfg1 = "[build]\nrustflags = [\"-Ctarget-cpu=x86-64\"]\n";
    let cfg2 = "[target.x86_64-unknown-linux-gnu]\nrustflags = \"--cfg=custom_target\"\n";
    let input = WorkspacePlanInput {
        snapshot: SavedDisk(SnapshotHash::hash_bytes(root_toml.as_bytes())),
        toolchain: SnapshotHash::hash_bytes(b"rustc-1.100.1"),
        workspace_root: "/ws",
        root_manifest_toml: root_toml,
        member_manifests: &[
            ("crates/app/Cargo.toml", app_toml),
            ("crates/core/Cargo.toml", core_toml),
        ],
        files: &[
            "crates/app/src/lib.rs",
            "crates/app/build.rs",
            "crates/core/src/lib.rs",
            "/ext/src/lib.rs",
        ],
        dependency_manifests: &[DependencyManifest {
            path: "/ext/Cargo.toml",
            text: "[package]\nname='ext'\nversion='1.0.0'",
            source: Some("registry+https://github.com/rust-lang/crates.io-index"),
        }],
        options: PlanOptions::default(),
        lockfile_toml: lock,
        config: CargoConfigInputs {
            config_tomls: &[(".cargo/config.toml", cfg1), (".cargo/local.toml", cfg2)],
            ..CargoConfigInputs::default()
        },
        target_triple: NATIVE_LINUX_X86_64,
        host_triple: NATIVE_LINUX_X86_64,
        command: PlanCommand::Build,
        package_filter: &["app"],
        features: &[],
        all_features: false,
        no_default_features: false,
        release: false,
    };
    let plan = plan_from_saved_disk(&input)?;
    assert_eq!(plan.fallback_reason, None);
    let app = plan
        .units
        .iter()
        .find(|u| u.package_name == "app" && !u.is_host)
        .ok_or("missing planned unit")?;
    assert_flags(app, &[], NO_FEATURES, &["--cfg=custom_target"]);
    assert_eq!(app.deps.len(), 3);
    let bs = plan
        .units
        .iter()
        .find(|u| u.is_host)
        .ok_or("missing planned unit")?;
    assert_eq!(
        bs.codegen_path,
        CodegenPath::Reference(FallbackReason::HostBuildScript)
    );
    Ok(())
}

#[test]
fn plan_workspace_and_profiles_handle_overrides_and_exclusions()
-> Result<(), Box<dyn std::error::Error>> {
    let manifest = r#"
[package]
name = "app"
version = "0.1.0"
edition = "2024"

[lib]
crate-type = ["cdylib"]

[features]
default = ["fast"]
fast = ["extra"]
extra = []

[dependencies]
ext = { version = "1.0.0", features = ["feat_a"] }

[dev-dependencies]
devdep = "1.0.0"

[profile.dev]
opt-level = 0
debug = "limited"
debug-assertions = true
overflow-checks = true
panic = "abort"

[profile.dev.package."*"]
opt-level = 2

[profile.custom]
inherits = "dev"
opt-level = "s"
"#;
    let lock = r#"
version = 3
[[package]]
name = "app"
version = "0.1.0"
dependencies = ["ext", "devdep"]
[[package]]
name = "ext"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
[[package]]
name = "devdep"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
"#;
    let mut test_input = base_input(manifest, lock);
    test_input.files = &["src/lib.rs", "/ext/src/lib.rs", "/devdep/src/lib.rs"];
    test_input.dependency_manifests = &[
        DependencyManifest {
            path: "/ext/Cargo.toml",
            text: "[package]\nname='ext'\nversion='1.0.0'\n[features]\nfeat_a=[]",
            source: Some("registry+https://github.com/rust-lang/crates.io-index"),
        },
        DependencyManifest {
            path: "/devdep/Cargo.toml",
            text: "[package]\nname='devdep'\nversion='1.0.0'",
            source: Some("registry+https://github.com/rust-lang/crates.io-index"),
        },
    ];
    let plan_simple = plan_from_saved_disk(&test_input)?;
    let app = plan_simple
        .units
        .iter()
        .find(|u| u.package_name == "app")
        .ok_or("missing planned unit")?;
    assert_eq!(app.profile.panic, PanicStrategy::Abort);
    assert_eq!(app.profile.debug, 1);
    assert_eq!(app.features, vec!["default", "extra", "fast"]);
    assert_eq!(
        app.codegen_path,
        CodegenPath::Reference(FallbackReason::ExternalAbiBoundary)
    );
    let ext = plan_simple
        .units
        .iter()
        .find(|u| u.package_name == "ext")
        .ok_or("missing planned unit")?;
    assert_eq!(ext.profile.opt_level, 2);
    assert_eq!(
        ext.codegen_path,
        CodegenPath::Reference(FallbackReason::UserOptLevelOverride)
    );

    test_input.command = PlanCommand::Test;
    test_input.all_features = true;
    test_input.release = true;
    let release_test = plan_from_saved_disk(&test_input)?;
    assert!(release_test.units.iter().any(|u| u.is_test));
    assert!(
        release_test
            .units
            .iter()
            .all(|u| u.codegen_path == CodegenPath::Reference(FallbackReason::ReleaseProfile))
    );
    Ok(())
}

#[test]
fn rustflags_env_target_and_error_paths_fail_closed() -> Result<(), Box<dyn std::error::Error>> {
    let manifest = r#"
[package]
name = "app"
version = "0.1.0"
[lib]
proc-macro = true
"#;
    let mut encoded = base_input(manifest, "");
    encoded.config.env_cargo_encoded_rustflags = Some("--cfg=foo\x1f-C\x1fopt-level=1");
    encoded.target_triple = "aarch64-unknown-linux-gnu";
    let plan = plan_from_saved_disk(&encoded)?;
    assert_eq!(
        plan.fallback_reason,
        Some(FallbackReason::UnsupportedTarget)
    );
    assert_eq!(
        plan.units[0].codegen_path,
        CodegenPath::Reference(FallbackReason::HostProcMacro)
    );
    assert_flags(&plan.units[0], &[], NO_FEATURES, &[]);

    let lib_manifest = "[package]\nname = \"libpkg\"\nversion = \"0.1.0\"\n";
    let mut cross_lib = base_input(lib_manifest, "");
    cross_lib.config.env_cargo_encoded_rustflags = Some("--cfg=foo\x1f-C\x1fopt-level=1");
    cross_lib.target_triple = "aarch64-unknown-linux-gnu";
    let cross_plan = plan_from_saved_disk(&cross_lib)?;
    assert_eq!(
        cross_plan.units[0].codegen_path,
        CodegenPath::Reference(FallbackReason::UnsupportedTarget)
    );
    assert_flags(
        &cross_plan.units[0],
        &[],
        NO_FEATURES,
        &["--cfg=foo", "-C", "opt-level=1"],
    );

    let mut quoted = base_input(manifest, "");
    quoted.config.env_rustflags = Some("--cfg 'a=\"b\"' -Z sanitizer=address -O -Clto=thin");
    let qplan = plan_from_saved_disk(&quoted)?;
    assert_eq!(
        qplan.fallback_reason,
        Some(FallbackReason::InstrumentationEnabled)
    );
    assert_eq!(
        qplan.units[0].codegen_path,
        CodegenPath::Reference(FallbackReason::HostProcMacro)
    );

    let mut dangling_c = base_input(manifest, "");
    dangling_c.config.env_rustflags = Some("-C");
    let dplan = plan_from_saved_disk(&dangling_c)?;
    assert_eq!(
        dplan.fallback_reason,
        Some(FallbackReason::UnclassifiedFlag)
    );

    let mut bad_flags = base_input(manifest, "");
    bad_flags.config.env_rustflags = Some("--cfg bad\0flag");
    assert!(plan_from_saved_disk(&bad_flags).is_err());

    let mut mixed_cfg = base_input(manifest, "");
    mixed_cfg.config.config_tomls = &[
        ("a.toml", "[build]\nrustflags = \"-O\"\n"),
        ("b.toml", "[build]\nrustflags = [\"-g\"]\n"),
    ];
    assert!(plan_from_saved_disk(&mixed_cfg).is_err());

    for bad_manifest in [
        "[package]\nname = \"a\"\nversion = \"0.1.0\"\n[profile.dev]\ninherits = \"release\"\n",
        "[package]\nname = \"a\"\nversion = \"0.1.0\"\n[profile.custom]\nopt-level = 1\n",
        "[package]\nname = \"a\"\nversion = \"0.1.0\"\n[profile.custom]\ninherits = \"nope\"\n",
        "[package]\nname = \"a\"\nversion = \"0.1.0\"\n[profile.a]\ninherits = \"b\"\n[profile.b]\ninherits = \"a\"\n",
        "[package]\nname = \"a\"\nversion = \"0.1.0\"\n[profile.dev.package.a]\nlto = \"thin\"\n",
        "[package]\nname = \"a\"\nversion = \"0.1.0\"\n[profile.dev]\npanic = \"bogus\"\n",
        "[package]\nname = \"a\"\nversion = \"0.1.0\"\n[profile.dev]\nopt-level = 9\n",
        "[package]\nname = \"a\"\nversion = \"0.1.0\"\n[profile.dev]\ndebug = 9\n",
        "[package]\nname = \"a\"\nversion = \"0.1.0\"\n[profile.dev]\nlto = \"bogus\"\n",
    ] {
        assert!(
            plan_from_saved_disk(&base_input(bad_manifest, "")).is_err(),
            "expected error for:\n{bad_manifest}"
        );
    }
    Ok(())
}
