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
