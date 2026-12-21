use crate::adapter::{SavedDisk, SnapshotHash};
use crate::error::CrabinaryError;
use crate::plan::{
    BuildPlan, CargoConfigInputs, DependencyManifest, PlanCommand, PlanOptions, WorkspacePlanInput,
    plan_from_saved_disk,
};

fn release_plan(
    version: &str,
    profiles: &str,
    profile: Option<&str>,
) -> Result<BuildPlan, CrabinaryError> {
    let root = format!(
        "[package]\nname='top'\nversion='0.1.0'\nedition='2024'\n\
         [dependencies]\nleaf={{path='leaf'}}\n{profiles}"
    );
    let leaf = format!("[package]\nname='leaf'\nversion='{version}'\nedition='2024'");
    plan_from_saved_disk(&WorkspacePlanInput {
        dependency_manifests: &[DependencyManifest {
            path: "leaf/Cargo.toml",
            text: &leaf,
            source: None,
        }],
        files: &["src/main.rs", "leaf/src/lib.rs"],
        options: PlanOptions {
            profile,
            ..PlanOptions::default()
        },
        release: profile.is_none(),
        ..release_request(&root)
    })
}

fn release_request(root: &str) -> WorkspacePlanInput<'_> {
    WorkspacePlanInput {
        snapshot: SavedDisk(SnapshotHash::hash_bytes(root.as_bytes())),
        toolchain: SnapshotHash::hash_bytes(b"rustc-1.100.1"),
        workspace_root: "/ws",
        root_manifest_toml: root,
        member_manifests: &[],
        dependency_manifests: &[],
        lockfile_toml: "",
        files: &[],
        options: PlanOptions::default(),
        config: CargoConfigInputs::default(),
        target_triple: "x86_64-unknown-linux-gnu",
        host_triple: "x86_64-unknown-linux-gnu",
        command: PlanCommand::Run,
        package_filter: &[],
        features: &[],
        all_features: false,
        no_default_features: false,
        release: true,
    }
}

#[test]
fn pinned_release_package_overflow_checks_match_version_components() -> Result<(), CrabinaryError> {
    for (version, selector, checked) in [
        ("1.2.3", "leaf@1", true),
        ("1.2.3", "leaf@1.2", true),
        ("1.2.3", "leaf@1.2.3", true),
        ("1.2.3", "leaf@2", false),
        ("1.2.3", "leaf:1", true),
        ("1.2.3", "leaf:1.2", true),
        ("1.2.3", "leaf:1.2.3", true),
        ("1.2.3", "leaf", true),
        ("1.2.3", "leaflet@1", false),
        ("10.2.3", "leaf@1", false),
        ("1.20.3", "leaf:1.2", false),
        ("1.2.30", "leaf@1.2.3", false),
        ("1.2.3+linux.07", "leaf@1.2.3", true),
        ("1.2.3-beta.1+linux.07", "leaf@1.2.3-beta.1", true),
        ("1.2.3-beta.1+linux.07", "leaf@1.2.3-beta.1+linux.07", true),
        ("1.2.3-beta.1+linux.07", "leaf@1.2.3-beta.1+linux.7", false),
        ("1.2.3-beta.1", "leaf@1.2.3-beta", false),
    ] {
        let profiles = format!("[profile.release.package.'{selector}']\noverflow-checks=true");
        let plan = release_plan(version, &profiles, None)?;
        assert_eq!(
            plan.units
                .iter()
                .map(|unit| (unit.package_name.as_str(), unit.profile.overflow_checks))
                .collect::<Vec<_>>(),
            [("leaf", checked), ("top", false)],
            "{selector} against leaf {version}"
        );
    }
    Ok(())
}

#[test]
fn pinned_package_override_preserves_inheritance_and_wildcard_scope() -> Result<(), CrabinaryError>
{
    let plan = release_plan(
        "1.2.3",
        "[profile.release.package.'*']\ndebug-assertions=true\n\
         [profile.release.package.'leaf:1.2']\noverflow-checks=false\n\
         [profile.fast]\ninherits='release'\n\
         [profile.fast.package.'leaf@1.2']\noverflow-checks=true\n\
         [profile.fast.package.'leaf@2']\noverflow-checks=false\n\
         [profile.fast.package.'leaf:2.1']\noverflow-checks=false",
        Some("fast"),
    )?;
    let leaf = &plan.units[0].profile;
    let top = &plan.units[1].profile;
    assert!(leaf.overflow_checks && leaf.debug_assertions);
    assert!(!top.overflow_checks && !top.debug_assertions);
    Ok(())
}

#[test]
fn pinned_invalid_package_specs_cannot_silently_drop_overflow_checks() {
    for selector in [
        "@1",
        "leaf@",
        "leaf@01",
        "leaf@1.02",
        "leaf@1.",
        "leaf@1.2.*",
        "leaf@>=1",
        "leaf@1.2+gpu",
        "leaf@1.2.3-01",
        "leaf@1.2.3+",
        "leaf@1.2.3.4",
        "leaf:1@2",
        "leaf@18446744073709551616",
        "other@bad",
        "https://example.org/repo#leaf@1",
    ] {
        let profiles = format!("[profile.release.package.'{selector}']\noverflow-checks=true");
        assert!(
            matches!(release_plan("1.2.3", &profiles, None),
                Err(CrabinaryError::Manifest { message, .. }) if message.contains(selector)),
            "invalid package spec {selector}"
        );
    }
}

#[test]
fn pinned_overlapping_package_specs_cannot_choose_safety_by_key_order() {
    let profiles = "[profile.release.package.'leaf@1']\noverflow-checks=true\n\
                    [profile.release.package.'leaf:1.2']\noverflow-checks=false";
    assert!(matches!(release_plan("1.2.3", profiles, None),
        Err(CrabinaryError::Manifest { message, .. }) if message.contains("leaf")));
}

const OVERLAP: &str = "[profile.release.package.'leaf@1']\noverflow-checks=true\n\
                       [profile.release.package.'leaf:1.2']\noverflow-checks=false";

fn plan_with_discovered_leaf(dependency: &str) -> Result<BuildPlan, CrabinaryError> {
    layered_plan(dependency, "", &[(".cargo/config.toml", OVERLAP)], None)
}

fn layered_plan(
    dependency: &str,
    profiles: &str,
    config_tomls: &[(&str, &str)],
    profile: Option<&str>,
) -> Result<BuildPlan, CrabinaryError> {
    let root = format!(
        "[package]\nname='top'\nversion='0.1.0'\nedition='2024'\n[dependencies]\n{dependency}\n{profiles}"
    );
    plan_from_saved_disk(&WorkspacePlanInput {
        dependency_manifests: &[
            DependencyManifest {
                path: "leaf/Cargo.toml",
                text: "[package]\nname='leaf'\nversion='1.2.3'\nedition='2024'",
                source: None,
            },
            DependencyManifest {
                path: "bridge/Cargo.toml",
                text: "[package]\nname='bridge'\nversion='0.1.0'\nedition='2024'\n\
                       [dependencies]\nleaf={path='../leaf'}",
                source: None,
            },
        ],
        files: &["src/main.rs", "leaf/src/lib.rs", "bridge/src/lib.rs"],
        config: CargoConfigInputs {
            config_tomls,
            ..CargoConfigInputs::default()
        },
        options: PlanOptions {
            profile,
            ..PlanOptions::default()
        },
        release: profile.is_none(),
        ..release_request(&root)
    })
}

#[test]
fn resolve_unused_nonmember_overrides_do_not_reject_top() -> Result<(), CrabinaryError> {
    let plan = plan_with_discovered_leaf("")?;
    assert_eq!(plan.units.len(), 1);
    assert_eq!(plan.units[0].package_name, "top");
    assert!(!plan.units[0].profile.overflow_checks);
    Ok(())
}

#[test]
fn resolve_direct_and_transitive_overlaps_point_to_the_conflicting_config_selector() {
    for dependency in ["leaf={path='leaf'}", "bridge={path='bridge'}"] {
        assert!(
            matches!(plan_with_discovered_leaf(dependency),
                Err(CrabinaryError::Manifest { path, line: 3, message })
                    if path == std::path::Path::new(".cargo/config.toml")
                        && message.contains("leaf@1.2.3")),
            "{dependency}"
        );
    }
}

#[test]
fn resolve_manifest_overlap_points_to_the_second_matching_selector() {
    assert!(matches!(release_plan("1.2.3", OVERLAP, None),
        Err(CrabinaryError::Manifest { path, line: 9, message })
            if path == std::path::Path::new("Cargo.toml") && message.contains("leaf@1.2.3")));
}

#[test]
fn third_distinct_selectors_conflict_only_for_planned_packages() -> Result<(), CrabinaryError> {
    for (outer_key, inner_key) in [
        ("leaf@1", "leaf:1.2"),
        ("leaf@1", "leaf@1.2"),
        ("leaf", "leaf@1"),
    ] {
        let outer = format!("[profile.release.package.'{outer_key}']\noverflow-checks=true");
        let inner = format!("\n\n[profile.release.package.'{inner_key}']\noverflow-checks=false");
        let configs = [
            ("../.cargo/config.toml", outer.as_str()),
            (".cargo/config.toml", inner.as_str()),
        ];
        for (manifest, layers) in [("", &configs[..]), (outer.as_str(), &configs[1..])] {
            let inactive = layered_plan("", manifest, layers, None)?;
            assert_eq!(inactive.units.len(), 1);
            assert_eq!(inactive.units[0].package_name, "top");
            assert!(
                matches!(layered_plan("leaf={path='leaf'}", manifest, layers, None),
                    Err(CrabinaryError::Manifest { path, line: 3, message })
                        if path == std::path::Path::new(".cargo/config.toml")
                            && message.contains("leaf@1.2.3")),
                "{outer_key} vs {inner_key} with {manifest:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn third_inherited_conflict_identifies_the_selected_child_rule() -> Result<(), CrabinaryError> {
    let inherited = "[profile.observed]\ninherits='release'";
    let configs = [
        (
            "../.cargo/config.toml",
            "[profile.release.package.'leaf@1']\noverflow-checks=true",
        ),
        (
            ".cargo/config.toml",
            "\n[profile.observed.package.'leaf:1.2']\noverflow-checks=false",
        ),
    ];
    let dependency = "bridge={path='bridge'}";
    let release = layered_plan(dependency, inherited, &configs, None)?;
    assert_eq!(release.units[0].package_name, "leaf");
    assert!(release.units[0].profile.overflow_checks);
    assert!(
        matches!(layered_plan(dependency, inherited, &configs, Some("observed")),
        Err(CrabinaryError::Manifest { path, line: 2, message })
            if path == std::path::Path::new(".cargo/config.toml") && message.contains("leaf@1.2.3"))
    );
    Ok(())
}

#[test]
fn third_inherited_unversioned_and_versioned_rules_are_distinct() {
    let profiles = "[profile.release.package.'*']\ndebug-assertions=true\n\
                    [profile.release.package.leaf]\noverflow-checks=false\n\
                    [profile.fast]\ninherits='release'\n\
                    [profile.fast.package.'leaf@1.2']\noverflow-checks=true";
    assert!(matches!(release_plan("1.2.3", profiles, Some("fast")),
        Err(CrabinaryError::Manifest { path, line: 13, message })
            if path == std::path::Path::new("Cargo.toml") && message.contains("leaf@1.2.3")));
}

#[test]
fn third_equivalent_selectors_merge_fields_above_wildcards() -> Result<(), CrabinaryError> {
    for (outer, inner) in [
        ("leaf@1", "leaf@1"),
        ("leaf@1", "leaf:1"),
        ("leaf@1.2", "leaf:1.2"),
    ] {
        let far = format!(
            "[profile.release.package.'{outer}']\noverflow-checks=true\ndebug-assertions=true"
        );
        for (selected, profile) in [("release", None), ("observed", Some("observed"))] {
            let near = format!(
                "[profile.{selected}.package.'*']\ndebug-assertions=false\ndebug=2\n\
                 [profile.{selected}.package.'{inner}']\noverflow-checks=false"
            );
            let plan = layered_plan(
                "leaf={path='leaf'}",
                "[profile.observed]\ninherits='release'",
                &[
                    ("../.cargo/config.toml", &far),
                    (".cargo/config.toml", &near),
                ],
                profile,
            )?;
            let leaf = &plan.units[0].profile;
            assert!(!leaf.overflow_checks, "{outer} vs {inner} in {selected}");
            assert!(leaf.debug_assertions);
            assert_eq!(leaf.debug, 2);
            assert_eq!(plan.units[1].profile.debug, 0);
        }
    }
    Ok(())
}
