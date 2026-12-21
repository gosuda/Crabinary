use crate::adapter::{SavedDisk, SnapshotHash};
use crate::error::CrabinaryError;
use crate::plan::{
    BuildPlan, CargoConfigInputs, DependencyManifest, PlanCommand, PlanOptions, WorkspacePlanInput,
    plan_from_saved_disk,
};
use std::assert_matches;
use std::path::Path;

fn input<'a>(root_manifest_toml: &'a str, lockfile_toml: &'a str) -> WorkspacePlanInput<'a> {
    WorkspacePlanInput {
        snapshot: SavedDisk(SnapshotHash::hash_bytes(root_manifest_toml.as_bytes())),
        toolchain: SnapshotHash::hash_bytes(b"rustc-1.100.1"),
        workspace_root: "/workspace",
        root_manifest_toml,
        member_manifests: &[],
        dependency_manifests: &[],
        files: &[],
        lockfile_toml,
        options: PlanOptions::default(),
        config: CargoConfigInputs::default(),
        target_triple: "x86_64-unknown-linux-gnu",
        host_triple: "x86_64-unknown-linux-gnu",
        command: PlanCommand::Build,
        package_filter: &[],
        features: &[],
        all_features: false,
        no_default_features: false,
        release: false,
    }
}

#[test]
fn workspace_linker_overrides_home_only_for_the_configured_target()
-> Result<(), Box<dyn std::error::Error>> {
    let home = "[target.x86_64-unknown-linux-gnu]\nlinker='tools/home-cc'";
    for (workspace, expected) in [
        (
            "[target.x86_64-unknown-linux-gnu]\nlinker='tools/workspace-cc'",
            "-Clinker=/workspace/tools/workspace-cc",
        ),
        (
            "[target.aarch64-unknown-linux-gnu]\nlinker='tools/other-cc'",
            "-Clinker=/home/me/tools/home-cc",
        ),
    ] {
        let plan = plan_from_saved_disk(&WorkspacePlanInput {
            config: CargoConfigInputs {
                config_tomls: &[
                    ("/home/me/.cargo/config.toml", home),
                    ("/workspace/.cargo/config.toml", workspace),
                ],
                ..CargoConfigInputs::default()
            },
            files: &["src/main.rs"],
            ..input("[package]\nname='app'\nversion='1.0.0'", "")
        })?;
        let app = plan.units.first().ok_or("missing app")?;
        let mut linkers = app
            .rustflags
            .iter()
            .map(String::as_str)
            .filter(|flag| flag.starts_with("-Clinker="));
        assert_eq!(linkers.next(), Some(expected));
        assert_eq!(linkers.next(), None);
    }
    Ok(())
}

fn linker_plan(home: &str, workspace: &str, cfg: &[&str]) -> Result<BuildPlan, CrabinaryError> {
    plan_from_saved_disk(&WorkspacePlanInput {
        config: CargoConfigInputs {
            config_tomls: &[
                ("/home/me/.cargo/config.toml", home),
                ("/workspace/.cargo/config.toml", workspace),
            ],
            ..CargoConfigInputs::default()
        },
        options: PlanOptions {
            target_cfg: cfg,
            host_cfg: &["unix"],
            ..PlanOptions::default()
        },
        files: &["src/main.rs"],
        ..input("[package]\nname='app'\nversion='1.0.0'", "")
    })
}

fn assert_linker(rustflags: &[String], expected: Option<&str>) {
    let mut linkers = rustflags
        .iter()
        .map(String::as_str)
        .filter(|flag| flag.starts_with("-Clinker="));
    assert_eq!(linkers.next(), expected);
    assert_eq!(linkers.next(), None);
}

#[test]
fn conditional_linker_follows_effective_target_cfg_and_config_origin()
-> Result<(), Box<dyn std::error::Error>> {
    let unix = "[target.'cfg(unix)']\nlinker='/bin/false'";
    let feature = "[target.'cfg(all(unix, target_feature = \"avx2\"))']\nlinker='tools/cc'";
    let native = &["unix"][..];
    let avx2 = &["unix", "target_feature=\"avx2\""][..];
    for (home, workspace, cfg, expected) in [
        ("", unix, native, Some("-Clinker=/bin/false")),
        ("", unix, &["windows"][..], None),
        (unix, feature, native, Some("-Clinker=/bin/false")),
        (feature, "", avx2, Some("-Clinker=/home/me/tools/cc")),
        (feature, feature, avx2, Some("-Clinker=/workspace/tools/cc")),
    ] {
        let plan = linker_plan(home, workspace, cfg)?;
        let app = plan.units.first().ok_or("missing app")?;
        assert_linker(&app.rustflags, expected);
    }
    Ok(())
}

#[test]
fn conditional_linker_rejects_distinct_matches_unless_triple_wins()
-> Result<(), Box<dyn std::error::Error>> {
    let unix = "[target.'cfg(unix)']\nlinker='unix-cc'";
    let linux = "[target.'cfg(target_os = \"linux\")']\nlinker='linux-cc'";
    let exact = "[target.x86_64-unknown-linux-gnu]\nlinker='exact-cc'";
    let cfg = &["unix", "target_os=\"linux\""];
    for (home, workspace) in [(unix, linux), (linux, unix)] {
        assert_matches!(
            linker_plan(home, workspace, cfg),
            Err(CrabinaryError::InvalidInput { .. })
        );
    }
    let both = format!("{unix}\n{linux}");
    for (home, workspace) in [(exact, both.as_str()), (both.as_str(), exact)] {
        let plan = linker_plan(home, workspace, cfg)?;
        let app = plan.units.first().ok_or("missing app")?;
        assert_linker(&app.rustflags, Some("-Clinker=exact-cc"));
    }
    Ok(())
}

#[test]
fn configured_linker_precedes_explicit_rustflags_linker() -> Result<(), Box<dyn std::error::Error>>
{
    let unix = "[target.'cfg(unix)']\nlinker='cc'";
    let plan = plan_from_saved_disk(&WorkspacePlanInput {
        config: CargoConfigInputs {
            config_tomls: &[
                ("/home/me/.cargo/config.toml", ""),
                ("/workspace/.cargo/config.toml", unix),
            ],
            env_rustflags: Some("-Clinker=/bin/false"),
            ..CargoConfigInputs::default()
        },
        options: PlanOptions {
            target_cfg: &["unix"],
            host_cfg: &["unix"],
            ..PlanOptions::default()
        },
        files: &["src/main.rs"],
        ..input("[package]\nname='app'\nversion='1.0.0'", "")
    })?;
    let app = plan.units.first().ok_or("missing app")?;
    let linkers: Vec<&str> = app
        .rustflags
        .iter()
        .map(String::as_str)
        .filter(|flag| flag.starts_with("-Clinker="))
        .collect();
    assert_eq!(linkers, vec!["-Clinker=cc", "-Clinker=/bin/false"]);
    Ok(())
}

#[test]
fn build_script_env_keeps_configured_linker_out_of_encoded_rustflags()
-> Result<(), Box<dyn std::error::Error>> {
    let unix = "[target.'cfg(unix)']\nlinker='cc'";
    let plan = plan_from_saved_disk(&WorkspacePlanInput {
        config: CargoConfigInputs {
            config_tomls: &[
                ("/home/me/.cargo/config.toml", ""),
                ("/workspace/.cargo/config.toml", unix),
            ],
            ..CargoConfigInputs::default()
        },
        options: PlanOptions {
            target_cfg: &["unix"],
            host_cfg: &["unix"],
            ..PlanOptions::default()
        },
        files: &["build.rs", "src/lib.rs"],
        ..input("[package]\nname='app'\nversion='1.0.0'", "")
    })?;
    let script = plan
        .units
        .iter()
        .find(|unit| unit.script_env.is_some())
        .ok_or("missing build script unit")?;
    let script_env = script.script_env.as_ref().ok_or("missing script env")?;
    assert_eq!(script_env.rustflags, [] as [String; 0]);
    assert!(script.rustflags.iter().any(|flag| flag == "-Clinker=cc"));
    Ok(())
}

#[test]
fn preselected_raw_flags_keep_final_cfg_dependency_linker_and_script_env()
-> Result<(), Box<dyn std::error::Error>> {
    let config = "[target.'cfg(fast)']\nlinker='cc'\n\
                  [target.'cfg(not(fast))']\nlinker='/bin/false'";
    let plan = plan_from_saved_disk(&WorkspacePlanInput {
        workspace_root: "/home/me/project",
        dependency_manifests: &[leaf_manifest("../leaf/Cargo.toml")],
        files: &["build.rs", "src/main.rs", "../leaf/src/lib.rs"],
        config: CargoConfigInputs {
            config_tomls: &[("/workspace/.cargo/config.toml", config)],
            env_cargo_encoded_rustflags: Some("--cfg=fast"),
            ..CargoConfigInputs::default()
        },
        options: PlanOptions {
            target_cfg: &["unix", "fast"],
            host_cfg: &["unix", "fast"],
            ..PlanOptions::default()
        },
        ..input(
            "[package]\nname='tool'\nversion='1.0.0'\n\
             [target.'cfg(fast)'.dependencies]\nleaf={path='../leaf'}",
            LOCKED_TOOL_LEAF,
        )
    })?;
    assert!(
        plan.units.iter().any(|unit| unit.package_name == "leaf"),
        "dependency gated by the final cfg(fast) is missing"
    );
    let tool = plan
        .units
        .iter()
        .find(|unit| unit.package_name == "tool" && unit.script_env.is_none())
        .ok_or("missing tool unit")?;
    let tool_rustflags: Vec<&str> = tool.rustflags.iter().map(String::as_str).collect();
    assert!(
        tool_rustflags.ends_with(&["-Clinker=cc", "--cfg=fast"]),
        "{tool_rustflags:?}"
    );
    assert!(!tool_rustflags.contains(&"-Cdebuginfo=1"));
    let script = plan
        .units
        .iter()
        .find(|unit| unit.script_env.is_some())
        .ok_or("missing build script unit")?;
    assert_eq!(
        script
            .script_env
            .as_ref()
            .ok_or("missing script env")?
            .rustflags
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["--cfg=fast"]
    );
    Ok(())
}

#[test]
fn cfg_probe_flags_seed_without_conditional_selectors() -> Result<(), Box<dyn std::error::Error>> {
    let seeded = |config: &str| {
        WorkspacePlanInput {
            config: CargoConfigInputs {
                config_tomls: &[("/workspace/.cargo/config.toml", config)],
                ..CargoConfigInputs::default()
            },
            options: PlanOptions {
                target_cfg: &["unix", "target_os=\"linux\""],
                host_cfg: &["unix"],
                ..PlanOptions::default()
            },
            ..input("[package]\nname='app'\nversion='1.0.0'", "")
        }
        .rustflags_for_cfg()
    };
    let build_and_conditional = "[build]\nrustflags=['--cfg=fast']\n\
         [target.'cfg(not(fast))']\nrustflags=['--cfg=portable']\n\
         [target.'cfg(unix)']\nlinker='cc'\n\
         [target.'cfg(not(portable))']\nlinker='other-cc'";
    assert_eq!(seeded(build_and_conditional)?, ["--cfg=fast"]);
    let exact_and_conditional = "[target.x86_64-unknown-linux-gnu]\nrustflags=['--cfg=exact']\n\
         [target.'cfg(not(fast))']\nrustflags=['--cfg=portable']";
    assert_eq!(seeded(exact_and_conditional)?, ["--cfg=exact"]);
    Ok(())
}

#[test]
fn explicit_target_script_identity_hashes_the_run_linker_separately()
-> Result<(), Box<dyn std::error::Error>> {
    fn script_of(plan: &BuildPlan) -> Result<&crate::plan::PlannedUnit, &'static str> {
        plan.units
            .iter()
            .find(|unit| unit.script_env.is_some())
            .ok_or("missing build script unit")
    }
    let script_plan = |linker: &str| {
        let config = format!("[target.'cfg(unix)']\nlinker='{linker}'");
        plan_from_saved_disk(&WorkspacePlanInput {
            config: CargoConfigInputs {
                config_tomls: &[("/workspace/.cargo/config.toml", config.as_str())],
                ..CargoConfigInputs::default()
            },
            options: PlanOptions {
                target_cfg: &["unix"],
                host_cfg: &["unix"],
                explicit_target: true,
                ..PlanOptions::default()
            },
            files: &["build.rs", "src/lib.rs"],
            ..input("[package]\nname='app'\nversion='1.0.0'", "")
        })
    };
    let cc_plan = script_plan("cc")?;
    let clang_plan = script_plan("clang")?;
    let cc_again_plan = script_plan("cc")?;
    let cc = script_of(&cc_plan)?;
    let clang = script_of(&clang_plan)?;
    let cc_again = script_of(&cc_again_plan)?;
    assert_ne!(cc.config_id, clang.config_id);
    assert_ne!(cc.unit_id, clang.unit_id);
    assert_ne!(cc.out_dir_rel, clang.out_dir_rel);
    assert_eq!(cc.config_id, cc_again.config_id);
    assert_eq!(cc.unit_id, cc_again.unit_id);
    assert_eq!(cc.out_dir_rel, cc_again.out_dir_rel);
    assert_eq!(
        cc.script_env
            .as_ref()
            .ok_or("missing script env")?
            .rustflags,
        [] as [String; 0]
    );
    assert!(!cc.rustflags.iter().any(|flag| flag == "-Clinker=cc"));
    Ok(())
}

#[test]
fn conditional_linker_cannot_silently_default_when_selection_fails()
-> Result<(), Box<dyn std::error::Error>> {
    let unix = "[target.'cfg(unix)']\nlinker='unix-cc'";
    for (config, cfg) in [
        (unix, &[][..]),
        (
            "[target.'cfg(not(unix, windows))']\nlinker='cc'",
            &["unix"][..],
        ),
        ("[target.'cfg(unix)']\nlinker=false", &["unix"][..]),
    ] {
        assert_matches!(
            linker_plan("", config, cfg),
            Err(CrabinaryError::InvalidInput { .. })
        );
    }
    let exact = "[target.x86_64-unknown-linux-gnu]\nlinker='exact-cc'";
    for (home, workspace) in [(unix, exact), (exact, unix)] {
        let plan = linker_plan(home, workspace, &[])?;
        let app = plan.units.first().ok_or("missing app")?;
        assert_linker(&app.rustflags, Some("-Clinker=exact-cc"));
    }
    Ok(())
}

const CODEC: &str = "[package]\nname='codec'\nversion='1.0.0'";
const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

fn git_plan(selector: &str, query: &str) -> Result<BuildPlan, CrabinaryError> {
    let root = format!(
        "[package]\nname='app'\nversion='1.0.0'\n[dependencies]\ncodec={{git='https://example.org/code', {selector}}}"
    );
    let source = format!("git+https://example.org/code{query}#{SHA}");
    let lock = format!(
        "version=4\n[[package]]\nname='app'\nversion='1.0.0'\ndependencies=['codec']\n\
         [[package]]\nname='codec'\nversion='1.0.0'\nsource='{source}'"
    );
    plan_from_saved_disk(&WorkspacePlanInput {
        dependency_manifests: &[DependencyManifest {
            path: "/codec/Cargo.toml",
            text: CODEC,
            source: Some(&source),
        }],
        files: &["src/lib.rs", "/codec/src/lib.rs"],
        ..input(&root, &lock)
    })
}

#[test]
fn contract_git_selector_changes_invalidate_the_saved_lock_edge()
-> Result<(), Box<dyn std::error::Error>> {
    for (selector, query, changed) in [
        ("branch='stable'", "?branch=stable", "branch='stable-next'"),
        ("tag='stable'", "?tag=stable", "branch='stable'"),
        (
            "branch='feat/one'",
            "?branch=feat%2Fone",
            "branch='feat%2Fone'",
        ),
        (
            "rev='0123456789abcdef0123456789abcdef01234567'",
            "?rev=0123456789abcdef0123456789abcdef01234567",
            "rev='abcdef0123456789abcdef0123456789abcdef01'",
        ),
        ("version='1'", "", "tag='stable'"),
        ("tag='v1'", "?tag=v1", "version='1'"),
    ] {
        let plan = git_plan(selector, query)?;
        let app = plan
            .units
            .iter()
            .find(|u| u.package_name == "app")
            .ok_or("missing app")?;
        let codec = plan
            .units
            .iter()
            .find(|u| u.package_name == "codec")
            .ok_or("missing codec")?;
        assert_eq!(app.deps, [codec.unit_id]);
        assert_eq!(codec.crate_root, Path::new("/codec/src/lib.rs"));
        assert_matches!(
            git_plan(changed, query),
            Err(CrabinaryError::Lockfile { .. })
        );
    }
    assert_matches!(
        git_plan(
            "rev='abcdef0123456789abcdef0123456789abcdef01'",
            "?rev=abcdef0123456789abcdef0123456789abcdef01"
        ),
        Err(CrabinaryError::Lockfile { .. })
    );
    Ok(())
}

#[test]
fn contract_git_aliases_use_their_own_reference_among_same_url_edges()
-> Result<(), Box<dyn std::error::Error>> {
    let root = "[package]\nname='app'\nversion='1.0.0'\n[dependencies]\n\
                next={package='codec',git='https://example.org/code',branch='stable'}\n\
                release={package='codec',git='https://example.org/code',tag='stable'}";
    let branch =
        "git+https://example.org/code?branch=stable#0123456789abcdef0123456789abcdef01234567";
    let tag = "git+https://example.org/code?tag=stable#abcdef0123456789abcdef0123456789abcdef01";
    let lock = format!(
        "version=4\n[[package]]\nname='app'\nversion='1.0.0'\n\
         dependencies=['codec 1.0.0 (git+https://example.org/code?tag=stable)',\
                       'codec 1.0.0 (git+https://example.org/code?branch=stable)']\n\
         [[package]]\nname='codec'\nversion='1.0.0'\nsource='{branch}'\n\
         [[package]]\nname='codec'\nversion='1.0.0'\nsource='{tag}'"
    );
    let manifests = [
        DependencyManifest {
            path: "/release/Cargo.toml",
            text: CODEC,
            source: Some(tag),
        },
        DependencyManifest {
            path: "/next/Cargo.toml",
            text: CODEC,
            source: Some(branch),
        },
    ];
    let request = WorkspacePlanInput {
        dependency_manifests: &manifests,
        files: &["src/lib.rs", "/release/src/lib.rs", "/next/src/lib.rs"],
        ..input(root, &lock)
    };
    let plan = plan_from_saved_disk(&request)?;
    let app = plan
        .units
        .iter()
        .find(|u| u.package_name == "app")
        .ok_or("missing app")?;
    for (name, path) in [
        ("next", "/next/src/lib.rs"),
        ("release", "/release/src/lib.rs"),
    ] {
        let edge = app
            .externs
            .iter()
            .find(|e| e.name == name)
            .ok_or("missing alias")?;
        assert_eq!(edge.crate_root, Path::new(path));
    }
    let stale = lock.replace(
        ",'codec 1.0.0 (git+https://example.org/code?branch=stable)'",
        "",
    );
    assert_matches!(
        plan_from_saved_disk(&WorkspacePlanInput {
            lockfile_toml: &stale,
            ..request
        }),
        Err(CrabinaryError::Lockfile { .. })
    );
    Ok(())
}

#[test]
fn contract_inherited_git_references_need_a_lock_edge() -> Result<(), CrabinaryError> {
    let root = "[workspace]\nmembers=['app']\n[workspace.dependencies]\n\
                codec={git='https://example.org/code',tag='v1'}";
    let app = "[package]\nname='app'\nversion='1.0.0'\n[dependencies]\ncodec.workspace=true";
    let source = "git+https://example.org/code?tag=v1#0123456789abcdef0123456789abcdef01234567";
    let lock = format!(
        "version=4\n[[package]]\nname='app'\nversion='1.0.0'\ndependencies=['codec']\n\
         [[package]]\nname='codec'\nversion='1.0.0'\nsource='{source}'"
    );
    let request = WorkspacePlanInput {
        member_manifests: &[("app/Cargo.toml", app)],
        dependency_manifests: &[DependencyManifest {
            path: "/codec/Cargo.toml",
            text: CODEC,
            source: Some(source),
        }],
        files: &["app/src/lib.rs", "/codec/src/lib.rs"],
        ..input(root, &lock)
    };
    let plan = plan_from_saved_disk(&request)?;
    assert!(
        plan.units
            .iter()
            .any(|u| u.source.as_deref() == Some(source))
    );
    assert_matches!(
        plan_from_saved_disk(&WorkspacePlanInput {
            lockfile_toml: "",
            ..request
        }),
        Err(CrabinaryError::Lockfile { .. })
    );
    let stale = root.replace("tag='v1'", "tag='v2'");
    assert_matches!(
        plan_from_saved_disk(&WorkspacePlanInput {
            root_manifest_toml: &stale,
            ..request
        }),
        Err(CrabinaryError::Lockfile { .. })
    );
    Ok(())
}

#[test]
fn contract_conflicting_git_references_are_not_silently_discarded() {
    for selector in [
        "branch='stable', tag='stable'",
        "rev='stable', branch='stable'",
        "branch=false",
    ] {
        assert_matches!(
            git_plan(selector, "?branch=stable"),
            Err(CrabinaryError::Manifest { .. })
        );
    }
}

fn workspace(defaults: &str) -> Result<BuildPlan, CrabinaryError> {
    let root = format!(
        "[workspace]\nmembers=['app','lib1','lib2','lib22','pkgs/lib3','pkgs/deep/lib4','tool']\n\
         default-members=[{defaults}]"
    );
    plan_from_saved_disk(&WorkspacePlanInput {
        member_manifests: &[
            ("app/Cargo.toml", "[package]\nname='app'"),
            ("lib1/Cargo.toml", "[package]\nname='first'"),
            ("lib2/Cargo.toml", "[package]\nname='second'"),
            ("lib22/Cargo.toml", "[package]\nname='long'"),
            ("pkgs/lib3/Cargo.toml", "[package]\nname='third'"),
            ("pkgs/deep/lib4/Cargo.toml", "[package]\nname='deep'"),
            ("tool/Cargo.toml", "[package]\nname='unrelated'"),
        ],
        files: &[
            "app/src/lib.rs",
            "lib1/src/lib.rs",
            "lib2/src/lib.rs",
            "lib22/src/lib.rs",
            "pkgs/lib3/src/lib.rs",
            "pkgs/deep/lib4/src/lib.rs",
            "tool/src/lib.rs",
        ],
        ..input(&root, "")
    })
}

#[test]
fn contract_default_members_expand_all_patterns_without_crossing_components()
-> Result<(), CrabinaryError> {
    for (defaults, expected) in [
        ("'app','lib1'", &["app", "first"][..]),
        ("'app','lib?'", &["app", "first", "second"]),
        ("'app','lib[1-2]','lib2'", &["app", "first", "second"]),
        ("'app','lib[!1]'", &["app", "second"]),
        ("'app','lib*'", &["app", "first", "long", "second"]),
        ("'app','*/l*b?'", &["app", "third"]),
        ("'app','./pkgs/*/lib[34]'", &["app", "deep"]),
        ("'tool'", &["unrelated"]),
    ] {
        let plan = workspace(defaults)?;
        let mut roots: Vec<_> = plan
            .units
            .iter()
            .filter(|u| plan.roots.contains(&u.unit_id))
            .map(|u| u.package_name.as_str())
            .collect();
        roots.sort_unstable();
        assert_eq!(roots, expected, "{defaults}");
    }
    Ok(())
}

#[test]
fn contract_unmatched_or_unsupported_defaults_cannot_leave_a_partial_plan() {
    for defaults in [
        "'app','missing'",
        "'app','lib[7-9]'",
        "'app','lib['",
        "'app','pkgs/**/lib4'",
        "'app','pkgs/*4'",
    ] {
        assert_matches!(workspace(defaults), Err(CrabinaryError::Manifest { .. }));
    }
}

#[test]
fn boundary_default_glob_rejects_every_saved_nonmember_directory() -> Result<(), CrabinaryError> {
    for (exclude, extra) in [
        ("", "pkgs/other/Cargo.toml"),
        ("exclude=['pkgs/other']", "pkgs/other/Cargo.toml"),
        ("", "pkgs/misc/notes.txt"),
        ("", "./pkgs/other/assets/docs/readme.txt"),
        ("", "/workspace/pkgs/other/src/lib.rs"),
    ] {
        let root =
            format!("[workspace]\nmembers=['pkgs/app']\ndefault-members=['pkgs/*']\n{exclude}");
        let request = WorkspacePlanInput {
            member_manifests: &[("pkgs/app/Cargo.toml", "[package]\nname='app'")],
            files: &[
                "pkgs/app/src/lib.rs",
                "/workspace-old/pkgs/other/src/lib.rs",
            ],
            ..input(&root, "")
        };
        let plan = plan_from_saved_disk(&request)?;
        assert_eq!(plan.roots, [plan.units[0].unit_id]);
        assert_eq!(plan.units[0].package_name, "app");
        assert_matches!(
            plan_from_saved_disk(&WorkspacePlanInput {
                files: &["pkgs/app/src/lib.rs", extra],
                ..request
            }),
            Err(CrabinaryError::Manifest { .. }),
            "{extra}, {exclude}"
        );
    }
    Ok(())
}

#[test]
fn boundary_default_glob_includes_directories_known_only_from_manifests() {
    let root = "[workspace]\nmembers=['pkgs/app']\ndefault-members=['pkgs/*']";
    for path in ["pkgs/other/Cargo.toml", "pkgs/group/sub/Cargo.toml"] {
        assert_matches!(
            plan_from_saved_disk(&WorkspacePlanInput {
                member_manifests: &[("pkgs/app/Cargo.toml", "[package]\nname='app'")],
                dependency_manifests: &[DependencyManifest {
                    path,
                    text: "[package]\nname='other'\n[lib]\npath='/workspace/shared/other.rs'",
                    source: None,
                }],
                files: &["pkgs/app/src/lib.rs", "/workspace/shared/other.rs"],
                ..input(root, "")
            }),
            Err(CrabinaryError::Manifest { .. }),
            "{path}"
        );
    }
}

#[test]
fn resolve_literal_default_reenters_a_saved_relative_member() -> Result<(), CrabinaryError> {
    let root = "[workspace]\nmembers=['pkgs/app']\ndefault-members=['../project/pkgs/app']";
    for package_filter in [&[][..], &["app"][..]] {
        let request = WorkspacePlanInput {
            workspace_root: "/home/me/project",
            member_manifests: &[("pkgs/app/Cargo.toml", "[package]\nname='app'")],
            files: &["pkgs/app/src/lib.rs"],
            package_filter,
            ..input(root, "")
        };
        let plan = plan_from_saved_disk(&request)?;
        assert_eq!(plan.roots, [plan.units[0].unit_id]);
        assert_eq!(plan.units[0].package_name, "app");
        let sibling = root.replace("../project/", "../project-copy/");
        assert_matches!(
            plan_from_saved_disk(&WorkspacePlanInput {
                root_manifest_toml: &sibling,
                ..request
            }),
            Err(CrabinaryError::Manifest { path, .. }) if path == Path::new("Cargo.toml")
        );
    }
    Ok(())
}

#[test]
fn resolve_declared_members_match_saved_aliases_in_both_directions() -> Result<(), CrabinaryError> {
    for (declared, saved) in [
        ("../project/pkgs/app", "pkgs/app"),
        ("pkgs/app", "../project/pkgs/app"),
    ] {
        let root =
            format!("[workspace]\nmembers=['{declared}','tool']\ndefault-members=['pkgs/app']");
        let manifest = format!("{saved}/Cargo.toml");
        let source = format!("{saved}/src/lib.rs");
        for (filter, expected) in [(&[][..], "app"), (&["tool"][..], "tool")] {
            let plan = plan_from_saved_disk(&WorkspacePlanInput {
                workspace_root: "/home/me/project",
                member_manifests: &[
                    (&manifest, "[package]\nname='app'"),
                    ("tool/Cargo.toml", "[package]\nname='tool'"),
                ],
                files: &[&source, "tool/src/lib.rs"],
                package_filter: filter,
                ..input(&root, "")
            })?;
            assert_eq!(plan.roots, [plan.units[0].unit_id]);
            assert_eq!(plan.units[0].package_name, expected);
        }
    }
    Ok(())
}

#[test]
fn third_selected_tool_links_the_saved_member_across_workspace_reentry()
-> Result<(), Box<dyn std::error::Error>> {
    for (declared, saved, dependency) in [
        ("pkgs/app", "../project/pkgs/app", "../pkgs/app"),
        ("../project/pkgs/app", "pkgs/app", "../../project/pkgs/app"),
        ("pkgs/app", "/home/me/project/pkgs/app", "../pkgs/app"),
    ] {
        let root = format!("[workspace]\nresolver='3'\nmembers=['{declared}','tool']");
        let tool = format!(
            "[package]\nname='tool'\nversion='1.0.0'\nedition='2024'\n\
             [dependencies]\napp={{path='{dependency}'}}"
        );
        let manifest = format!("{saved}/Cargo.toml");
        let source = format!("{saved}/src/lib.rs");
        let plan = plan_from_saved_disk(&WorkspacePlanInput {
            workspace_root: "/home/me/project",
            member_manifests: &[
                (&manifest, "[package]\nname='app'\nversion='1.0.0'"),
                ("tool/Cargo.toml", &tool),
            ],
            files: &[&source, "tool/src/main.rs"],
            package_filter: &["tool"],
            ..input(&root, "")
        })?;
        let [app, tool] = plan.units.as_slice() else {
            return Err("expected the app library and its tool consumer".into());
        };
        assert_eq!(tool.package_name, "tool");
        assert_eq!(plan.roots, [tool.unit_id]);
        assert_eq!(app.package_name, "app");
        assert_eq!(app.manifest_dir, Path::new(saved));
        assert_eq!(app.crate_root, Path::new(&source));
        assert_eq!(tool.deps, [app.unit_id]);
        let [edge] = tool.externs.as_slice() else {
            return Err("expected one library input to tool".into());
        };
        assert_eq!(edge.name, "app");
        assert_eq!(edge.unit_id, app.unit_id);
        assert_eq!(edge.crate_root, app.crate_root);
    }
    Ok(())
}

#[test]
fn third_root_path_dependency_distinguishes_reentry_from_sibling_and_registry()
-> Result<(), Box<dyn std::error::Error>> {
    let leaf = "[package]\nname='leaf'\nversion='1.0.0'";
    let registry = "registry+https://github.com/rust-lang/crates.io-index";
    let manifests = [
        DependencyManifest {
            path: "../project/leaf/Cargo.toml",
            text: leaf,
            source: None,
        },
        DependencyManifest {
            path: "../project-copy/leaf/Cargo.toml",
            text: leaf,
            source: None,
        },
        DependencyManifest {
            path: "leaf/Cargo.toml",
            text: leaf,
            source: Some(registry),
        },
    ];
    for (dependency, source, origin) in [
        (
            "{path='../project-copy/leaf'}",
            "../project-copy/leaf/src/lib.rs",
            None,
        ),
        ("'1'", "leaf/src/lib.rs", Some(registry)),
        ("{path='leaf'}", "../project/leaf/src/lib.rs", None),
    ] {
        let root = format!("[package]\nname='tool'\n[dependencies]\nleaf={dependency}");
        let plan = plan_from_saved_disk(&WorkspacePlanInput {
            workspace_root: "/home/me/project",
            dependency_manifests: &manifests,
            files: &[
                "src/main.rs",
                "../project/leaf/src/lib.rs",
                "../project-copy/leaf/src/lib.rs",
                "leaf/src/lib.rs",
            ],
            ..input(&root, "")
        })?;
        let [leaf, tool] = plan.units.as_slice() else {
            return Err("expected only the requested leaf and tool".into());
        };
        assert_eq!(plan.roots, [tool.unit_id]);
        assert_eq!(leaf.source.as_deref(), origin);
        assert_eq!(leaf.crate_root, Path::new(source));
        assert_eq!(tool.deps, [leaf.unit_id]);
    }
    Ok(())
}

const LOCKED_TOOL_LEAF: &str = "version=4\n\
    [[package]]\nname='leaf'\nversion='1.0.0'\n\
    [[package]]\nname='tool'\nversion='1.0.0'\ndependencies=['leaf']";

const LEAF: &str = "[package]\nname='leaf'\nversion='1.0.0'";
const RELATIVE_LEAF: &str = "../leaf";
const ABSOLUTE_LEAF: &str = "/home/me/leaf";

fn leaf_manifest(path: &str) -> DependencyManifest<'_> {
    DependencyManifest {
        path,
        text: LEAF,
        source: None,
    }
}

fn root_path_leaf_plan(
    dependency: &str,
    manifests: &[DependencyManifest<'_>],
) -> Result<BuildPlan, CrabinaryError> {
    let root = format!(
        "[package]\nname='tool'\nversion='1.0.0'\n[dependencies]\nleaf={{path='{dependency}'}}"
    );
    let mut file_paths = vec!["src/main.rs".to_owned()];
    for manifest in manifests {
        let dir = manifest.path.trim_end_matches("/Cargo.toml");
        file_paths.push(format!("{dir}/src/lib.rs"));
    }
    let files: Vec<&str> = file_paths.iter().map(String::as_str).collect();
    plan_from_saved_disk(&WorkspacePlanInput {
        workspace_root: "/home/me/project",
        dependency_manifests: manifests,
        files: &files,
        ..input(&root, LOCKED_TOOL_LEAF)
    })
}

#[test]
fn third_root_path_library_identity_matches_relative_and_absolute_spellings()
-> Result<(), Box<dyn std::error::Error>> {
    let decoy = leaf_manifest("../leaf-copy/Cargo.toml");
    for dependency in [RELATIVE_LEAF, ABSOLUTE_LEAF] {
        assert_matches!(
            root_path_leaf_plan(dependency, &[decoy]),
            Err(CrabinaryError::Lockfile { .. }),
            "{dependency}"
        );
    }
    for (dependency, saved) in [
        (RELATIVE_LEAF, RELATIVE_LEAF),
        (ABSOLUTE_LEAF, ABSOLUTE_LEAF),
        (RELATIVE_LEAF, ABSOLUTE_LEAF),
        (ABSOLUTE_LEAF, RELATIVE_LEAF),
    ] {
        let manifest = format!("{saved}/Cargo.toml");
        let saved_leaf = leaf_manifest(&manifest);
        let source = Path::new(saved).join("src/lib.rs");
        for manifests in [[saved_leaf, decoy], [decoy, saved_leaf]] {
            let plan = root_path_leaf_plan(dependency, &manifests)?;
            let [leaf_unit, tool_unit] = plan.units.as_slice() else {
                return Err("expected the leaf library and tool consumer".into());
            };
            assert_eq!(plan.roots, [tool_unit.unit_id]);
            assert_eq!(leaf_unit.package_name, "leaf");
            assert_eq!(leaf_unit.source, None);
            assert_eq!(leaf_unit.manifest_dir, Path::new(saved));
            assert_eq!(leaf_unit.crate_root, source);
            assert_eq!(tool_unit.deps, [leaf_unit.unit_id]);
            let [edge] = tool_unit.externs.as_slice() else {
                return Err("expected one leaf extern input to tool".into());
            };
            assert_eq!(edge.name, "leaf");
            assert_eq!(edge.unit_id, leaf_unit.unit_id);
            assert_eq!(edge.crate_root, source);
        }
    }
    Ok(())
}

#[test]
fn third_root_path_library_rejects_duplicate_relative_and_absolute_declarations() {
    for (first, second) in [
        (RELATIVE_LEAF, ABSOLUTE_LEAF),
        (ABSOLUTE_LEAF, RELATIVE_LEAF),
    ] {
        let first_manifest = format!("{first}/Cargo.toml");
        let second_manifest = format!("{second}/Cargo.toml");
        let manifests = [
            leaf_manifest(&first_manifest),
            leaf_manifest(&second_manifest),
        ];
        for dependency in [RELATIVE_LEAF, ABSOLUTE_LEAF] {
            assert_matches!(
                root_path_leaf_plan(dependency, &manifests),
                Err(CrabinaryError::Manifest { path, message, .. })
                    if path == Path::new(&second_manifest)
                        && message.contains("duplicate package"),
                "{first}, {second}, {dependency}"
            );
        }
    }
}

#[test]
fn resolve_member_exclusions_distinguish_reentry_from_an_external_exact_key()
-> Result<(), CrabinaryError> {
    for (declared, excluded) in [
        ("../project/pkgs/app", "pkgs/app"),
        ("pkgs/app", "../project/pkgs/app"),
    ] {
        let root = format!(
            "[workspace]\nmembers=['{declared}','../project-copy/pkgs/app']\n\
             exclude=['{excluded}']\ndefault-members=['../project-copy/pkgs/app']"
        );
        let request = WorkspacePlanInput {
            workspace_root: "/home/me/project",
            member_manifests: &[(
                "../project-copy/pkgs/app/Cargo.toml",
                "[package]\nname='other'",
            )],
            files: &["../project-copy/pkgs/app/src/lib.rs"],
            ..input(&root, "")
        };
        let plan = plan_from_saved_disk(&request)?;
        assert_eq!(plan.roots, [plan.units[0].unit_id]);
        assert_eq!(plan.units[0].package_name, "other");
        let sibling = root.replace(
            &format!("exclude=['{excluded}']"),
            "exclude=['../else/pkgs/app']",
        );
        assert_matches!(
            plan_from_saved_disk(&WorkspacePlanInput {
                root_manifest_toml: &sibling,
                ..request
            }),
            Err(CrabinaryError::Manifest { path, .. }) if path == Path::new("Cargo.toml")
        );
    }
    Ok(())
}

#[test]
fn pinned_reentering_member_accepts_exact_defaults_with_or_without_a_glob()
-> Result<(), CrabinaryError> {
    for defaults in ["'pkgs/app','pkgs/*'", "'pkgs/app'"] {
        let root =
            format!("[workspace]\nmembers=['../project/pkgs/app']\ndefault-members=[{defaults}]");
        for package_filter in [&[][..], &["app"][..]] {
            let plan = plan_from_saved_disk(&WorkspacePlanInput {
                workspace_root: "/home/me/project",
                member_manifests: &[("../project/pkgs/app/Cargo.toml", "[package]\nname='app'")],
                files: &[
                    "../project/pkgs/app/src/lib.rs",
                    "../project-copy/pkgs/misc/notes.txt",
                    "/../home/me/project-copy/pkgs/misc/notes.txt",
                ],
                package_filter,
                ..input(&root, "")
            })?;
            assert_eq!(plan.roots, [plan.units[0].unit_id]);
            assert_eq!(plan.units[0].package_name, "app");
        }
    }
    Ok(())
}

#[test]
fn pinned_default_glob_rejects_clamped_nonmember_file_even_with_package_filter() {
    for filter in [&[][..], &["tool"][..]] {
        assert_matches!(
            plan_from_saved_disk(&WorkspacePlanInput {
                files: &[
                    "pkgs/app/src/lib.rs",
                    "tool/src/lib.rs",
                    "/../home/me/project/pkgs/misc/notes.txt",
                ],
                ..glob_request(filter)
            }),
            Err(CrabinaryError::Manifest { path, .. }) if path == Path::new("Cargo.toml"),
            "{filter:?}"
        );
    }
}

#[test]
fn pinned_default_glob_rejects_clamped_manifest_only_ancestor_even_with_package_filter() {
    for filter in [&[][..], &["tool"][..]] {
        assert_matches!(
            plan_from_saved_disk(&WorkspacePlanInput {
                dependency_manifests: &[DependencyManifest {
                    path: "/../home/me/project/pkgs/misc/nested/Cargo.toml",
                    text: "[package]\nname='other'\n[lib]\npath='/shared/other.rs'",
                    source: None,
                }],
                files: &["pkgs/app/src/lib.rs", "tool/src/lib.rs", "/shared/other.rs"],
                ..glob_request(filter)
            }),
            Err(CrabinaryError::Manifest { path, .. }) if path == Path::new("Cargo.toml"),
            "{filter:?}"
        );
    }
}

fn registry_plan(
    source: &str,
    dependency: &str,
    registries: &[(&str, &str)],
) -> Result<BuildPlan, CrabinaryError> {
    let root =
        format!("[package]\nname='app'\nversion='1.0.0'\n[dependencies]\ncodec={dependency}");
    let lock = format!(
        "version=4\n[[package]]\nname='app'\nversion='1.0.0'\ndependencies=['codec']\n\
         [[package]]\nname='codec'\nversion='1.0.0'\nsource='{source}'"
    );
    plan_from_saved_disk(&WorkspacePlanInput {
        config: CargoConfigInputs {
            registries,
            ..CargoConfigInputs::default()
        },
        dependency_manifests: &[DependencyManifest {
            path: "/codec/Cargo.toml",
            text: CODEC,
            source: Some(source),
        }],
        files: &["src/lib.rs", "/codec/src/lib.rs"],
        ..input(&root, &lock)
    })
}

#[test]
fn pinned_unqualified_dependency_cannot_retain_a_removed_registry_edge()
-> Result<(), Box<dyn std::error::Error>> {
    let canonical = "registry+https://github.com/rust-lang/crates.io-index";
    let named = "{version='1',registry='internal'}";
    for source in [
        canonical,
        "registry+https://internal",
        "sparse+https://internal/",
    ] {
        let internal = [("internal", source)];
        let default = [("crates-io", source)];
        for (dependency, registries) in [(named, &internal), ("'1'", &default)] {
            let plan = registry_plan(source, dependency, registries)?;
            let app = plan
                .units
                .iter()
                .find(|u| u.package_name == "app")
                .ok_or("missing app")?;
            let codec = plan
                .units
                .iter()
                .find(|u| u.package_name == "codec")
                .ok_or("missing codec")?;
            assert_eq!(app.deps, [codec.unit_id]);
            assert_eq!(codec.source.as_deref(), Some(source));
        }
        assert_matches!(
            registry_plan(source, named, &[]),
            Err(CrabinaryError::Lockfile { .. })
        );
        if source == canonical {
            let plan = registry_plan(source, "'1'", &[])?;
            assert!(
                plan.units
                    .iter()
                    .any(|u| u.source.as_deref() == Some(canonical))
            );
        } else {
            for registries in [&internal[..], &[("crates-io", canonical)], &[]] {
                assert_matches!(
                    registry_plan(source, "'1'", registries),
                    Err(CrabinaryError::Lockfile { .. }),
                    "{source}, {registries:?}"
                );
            }
        }
    }
    Ok(())
}

fn glob_request<'a>(package_filter: &'a [&'a str]) -> WorkspacePlanInput<'a> {
    WorkspacePlanInput {
        workspace_root: "/home/me/project",
        member_manifests: &[
            ("pkgs/app/Cargo.toml", "[package]\nname='app'"),
            ("tool/Cargo.toml", "[package]\nname='tool'"),
        ],
        package_filter,
        ..input(
            "[workspace]\nmembers=['pkgs/app','tool']\ndefault-members=['pkgs/*']",
            "",
        )
    }
}

#[test]
fn emission_default_glob_checks_saved_files_that_reenter_the_workspace()
-> Result<(), CrabinaryError> {
    for (filter, expected) in [(&[][..], "app"), (&["tool"][..], "tool")] {
        let request = WorkspacePlanInput {
            files: &[
                "pkgs/app/src/lib.rs",
                "tool/src/lib.rs",
                "../project/pkgs/app/docs/notes.txt",
                "/home/me/project/pkgs/app/README",
                "../project-copy/pkgs/misc/notes.txt",
                "/home/me/elsewhere/pkgs/misc/notes.txt",
            ],
            ..glob_request(filter)
        };
        let plan = plan_from_saved_disk(&request)?;
        assert_eq!(plan.roots, [plan.units[0].unit_id]);
        assert_eq!(plan.units[0].package_name, expected);
        for extra in [
            "../project/pkgs/misc/notes.txt",
            "nested/../../../me/project/pkgs/misc/docs/notes.txt",
            "/home/me/project/../project/pkgs/misc/notes.txt",
        ] {
            assert_matches!(
                plan_from_saved_disk(&WorkspacePlanInput {
                    files: &[
                        "pkgs/app/src/lib.rs",
                        "tool/src/lib.rs",
                        "../project/pkgs/app/docs/notes.txt",
                        "../project-copy/pkgs/misc/notes.txt",
                        extra,
                    ],
                    ..request
                }),
                Err(CrabinaryError::Manifest { path, .. }) if path == Path::new("Cargo.toml"),
                "{filter:?}, {extra}"
            );
        }
    }
    Ok(())
}

#[test]
fn emission_default_glob_checks_manifest_only_ancestors_that_reenter_the_workspace()
-> Result<(), CrabinaryError> {
    let external = DependencyManifest {
        path: "../project-copy/pkgs/misc/Cargo.toml",
        text: "[package]\nname='external'\n[lib]\npath='/shared/external.rs'",
        source: None,
    };
    for (filter, expected) in [(&[][..], "app"), (&["tool"][..], "tool")] {
        let request = WorkspacePlanInput {
            dependency_manifests: &[external],
            files: &[
                "pkgs/app/src/lib.rs",
                "tool/src/lib.rs",
                "/shared/external.rs",
                "/shared/other.rs",
            ],
            ..glob_request(filter)
        };
        let plan = plan_from_saved_disk(&request)?;
        assert_eq!(plan.roots, [plan.units[0].unit_id]);
        assert_eq!(plan.units[0].package_name, expected);
        for path in [
            "../project/pkgs/misc/Cargo.toml",
            "../../me/project/pkgs/misc/nested/Cargo.toml",
            "/home/me/project/pkgs/misc/nested/Cargo.toml",
        ] {
            assert_matches!(
                plan_from_saved_disk(&WorkspacePlanInput {
                    dependency_manifests: &[external, DependencyManifest {
                        path,
                        text: "[package]\nname='other'\n[lib]\npath='/shared/other.rs'",
                        source: None,
                    }],
                    ..request
                }),
                Err(CrabinaryError::Manifest { path: manifest, .. }) if manifest == Path::new("Cargo.toml"),
                "{filter:?}, {path}"
            );
        }
    }
    Ok(())
}

#[test]
fn boundary_explicit_package_replaces_valid_defaults_but_cannot_bypass_invalid_ones()
-> Result<(), CrabinaryError> {
    let root = "[workspace]\nmembers=['pkgs/app','tool']\ndefault-members=['pkgs/*']";
    let request = WorkspacePlanInput {
        member_manifests: &[
            ("pkgs/app/Cargo.toml", "[package]\nname='app'"),
            ("tool/Cargo.toml", "[package]\nname='tool'"),
        ],
        files: &["pkgs/app/src/lib.rs", "tool/src/lib.rs"],
        package_filter: &["tool"],
        ..input(root, "")
    };
    let plan = plan_from_saved_disk(&request)?;
    assert_eq!(plan.roots, [plan.units[0].unit_id]);
    assert_eq!(plan.units[0].package_name, "tool");
    assert_matches!(
        plan_from_saved_disk(&WorkspacePlanInput {
            files: &["pkgs/app/src/lib.rs", "tool/src/lib.rs", "pkgs/misc/readme"],
            ..request
        }),
        Err(CrabinaryError::Manifest { .. })
    );
    for invalid in ["pkgs/missing", "pkgs/no-match*"] {
        let manifest = root.replace("pkgs/*", invalid);
        assert_matches!(
            plan_from_saved_disk(&WorkspacePlanInput {
                root_manifest_toml: &manifest,
                ..request
            }),
            Err(CrabinaryError::Manifest { .. }),
            "{invalid}"
        );
    }
    Ok(())
}
