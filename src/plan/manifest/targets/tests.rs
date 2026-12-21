use crate::adapter::{SavedDisk, SnapshotHash};
use crate::error::CrabinaryError;
use crate::plan::{
    CargoConfigInputs, PlanCommand, PlanOptions, TargetKind, TargetSelection, UnitMode,
    WorkspacePlanInput, plan_from_saved_disk,
};
use std::assert_matches;
use std::path::Path;

fn input(root_manifest_toml: &str) -> WorkspacePlanInput<'_> {
    WorkspacePlanInput {
        snapshot: SavedDisk(SnapshotHash::hash_bytes(root_manifest_toml.as_bytes())),
        toolchain: SnapshotHash::hash_bytes(b"rustc-1.100.1"),
        workspace_root: "/workspace",
        root_manifest_toml,
        member_manifests: &[],
        dependency_manifests: &[],
        files: &["src/lib.rs"],
        lockfile_toml: "",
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
fn pinned_default_roots_ignore_library_requirements_without_enabling_the_bin()
-> Result<(), CrabinaryError> {
    for (kind, setting) in [
        (TargetKind::Lib, ""),
        (TargetKind::ProcMacro, "proc-macro=true"),
    ] {
        let manifest = format!(
            "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n\
             [features]\nfast=[]\n[lib]\nrequired-features=['fast']\n{setting}\n\
             [[bin]]\nname='tool'\npath='src/main.rs'\nrequired-features=['fast']"
        );
        for (command, modes) in [
            (
                PlanCommand::Test,
                &[UnitMode::Harness, UnitMode::DocTest][..],
            ),
            (PlanCommand::Build, &[UnitMode::Normal][..]),
            (PlanCommand::Check, &[UnitMode::Normal][..]),
        ] {
            let plan = plan_from_saved_disk(&WorkspacePlanInput {
                command,
                files: &["src/lib.rs", "src/main.rs"],
                ..input(&manifest)
            })?;
            assert_eq!(plan.roots.len(), modes.len(), "{kind:?} {command:?}");
            for &mode in modes {
                assert!(
                    plan.units.iter().any(|unit| unit.kind == kind
                        && unit.mode == mode
                        && unit.features.is_empty()
                        && plan.roots.contains(&unit.unit_id)),
                    "missing unfeatured {kind:?} {mode:?} root for {command:?}"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn pinned_all_targets_gates_only_non_libraries_on_the_same_feature() -> Result<(), CrabinaryError> {
    let mut request = input(
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n\
         [features]\nfast=[]\n[lib]\nrequired-features=['fast']\n\
         [[bin]]\nname='tool'\nrequired-features=['fast']\n\
         [[example]]\nname='demo'\nrequired-features=['fast']\n\
         [[test]]\nname='suite'\nrequired-features=['fast']\n\
         [[bench]]\nname='speed'\nrequired-features=['fast']",
    );
    request.files = &[
        "src/lib.rs",
        "src/bin/tool.rs",
        "examples/demo.rs",
        "tests/suite.rs",
        "benches/speed.rs",
    ];
    request.command = PlanCommand::Test;
    request.options.targets = &[TargetSelection::All];
    let kinds = [
        TargetKind::Lib,
        TargetKind::Bin,
        TargetKind::Example,
        TargetKind::IntegrationTest,
        TargetKind::Bench,
    ];
    for (features, expected) in [(&[][..], &kinds[..1]), (&["fast"][..], &kinds[..])] {
        request.features = features;
        let plan = plan_from_saved_disk(&request)?;
        assert_eq!(plan.roots.len(), expected.len());
        for &kind in expected {
            assert!(
                plan.units
                    .iter()
                    .any(|unit| unit.kind == kind && plan.roots.contains(&unit.unit_id)),
                "missing {kind:?} with {features:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn pinned_target_paths_clamp_absolute_parents_but_preserve_relative_escape()
-> Result<(), CrabinaryError> {
    for (declared, saved) in [
        ("/tmp/../../../shared/src/lib.rs", "/shared/src/lib.rs"),
        ("../tmp/../../shared/src/lib.rs", "../../shared/src/lib.rs"),
        ("src/inner/../lib.rs", "src/lib.rs"),
    ] {
        let manifest =
            format!("[package]\nname='probe'\nversion='0.1.0'\n[lib]\npath='{declared}'");
        let plan = plan_from_saved_disk(&WorkspacePlanInput {
            files: &[saved],
            ..input(&manifest)
        })?;
        assert_eq!(plan.units[0].crate_root, Path::new(saved));
    }
    Ok(())
}

#[test]
fn pinned_default_glob_rejects_above_root_reentry_but_not_external_siblings()
-> Result<(), CrabinaryError> {
    let mut request =
        input("[workspace]\nresolver='3'\nmembers=['crates/app']\ndefault-members=['crates/*']");
    request.member_manifests = &[(
        "crates/app/Cargo.toml",
        "[package]\nname='app'\nversion='0.1.0'",
    )];
    request.files = &[
        "crates/app/src/lib.rs",
        "../crates/sibling/src/lib.rs",
        "/../../workspace-other/crates/sibling/src/lib.rs",
    ];
    let plan = plan_from_saved_disk(&request)?;
    assert_eq!(plan.roots, [plan.units[0].unit_id]);
    assert_eq!(plan.units[0].crate_root, Path::new("crates/app/src/lib.rs"));
    for nonmember in [
        "/workspace/crates/extra/src/lib.rs",
        "/../workspace/crates/extra/src/lib.rs",
        "/tmp/../../../workspace/crates/extra/src/lib.rs",
    ] {
        assert_matches!(
            plan_from_saved_disk(&WorkspacePlanInput {
                files: &["crates/app/src/lib.rs", nonmember],
                ..request
            }),
            Err(CrabinaryError::Manifest { .. })
        );
    }
    Ok(())
}
