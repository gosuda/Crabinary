use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

use super::{Workspace, adapter_binary, compile, list};
use crate::adapter::{AdapterRequest, AdapterResponse, ArtifactKind, CompileUnitRequest};
use crate::codegen_policy::AdapterClient;

fn linker_flag(ws: &Workspace) -> String {
    linker_after(ws, "")
}

fn linker_after(ws: &Workspace, action: &str) -> String {
    let linker = ws.0.join("cc");
    fs::write(
        &linker,
        format!(
            r#"#!/bin/sh
set -eu
/usr/bin/cc "$@"
cd "${{0%/*}}"
if [ -f victim ]; then
    IFS= read -r name < victim
    mv "out/$name" lost
    if [ -f decoy ]; then
        IFS= read -r neighbor < decoy
        if [ -n "$neighbor" ]; then
            ln lost "out/$neighbor"
        fi
    else
        ln lost out/libprobe_v2.a
    fi
fi
{action}
"#
        ),
    )
    .unwrap();
    fs::set_permissions(&linker, fs::Permissions::from_mode(0o700)).unwrap();
    format!("-Clinker={}", linker.display())
}

fn assert_rejected_link(
    client: &mut AdapterClient,
    request: &CompileUnitRequest<'_>,
    reply: &AdapterResponse,
) {
    assert!(
        matches!(reply, AdapterResponse::Error { code: 1, .. }),
        "{reply:?}"
    );
    assert_eq!(client.ping(45).unwrap(), 45);
    let checked = client
        .compile_unit(&CompileUnitRequest {
            emit_kind: "metadata",
            check_only: true,
            ..*request
        })
        .unwrap();
    assert!(checked.success, "{}", checked.stderr);
    assert_eq!(checked.artifacts.len(), 1);
    assert_eq!(checked.artifacts[0].kind, ArtifactKind::Rmeta);
}

#[test]
fn pinned_link_rejects_an_rlib_hardlinked_over_the_cdylib() {
    let ws = Workspace::new("pinned-link-alias");
    let src = ws.0.join("lib.rs");
    fs::write(&src, "pub fn answer() -> u32 { 42 }").unwrap();
    let flag = linker_after(
        &ws,
        "mv out/libprobe.so linked.so\nln out/libprobe.rlib out/libprobe.so",
    );
    let out = ws.0.join("out");
    let mut args = Vec::new();
    let request = CompileUnitRequest {
        out_dir: out.to_str().unwrap(),
        ..compile(
            &ws,
            &src,
            list(&["--crate-type=rlib,cdylib", &flag], &mut args),
        )
    };
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let reply = client
        .request(&AdapterRequest::CompileUnit(request))
        .unwrap();
    assert!(
        fs::read(ws.0.join("linked.so"))
            .unwrap()
            .starts_with(b"\x7fELF")
    );
    let rlib = out.join("libprobe.rlib");
    assert!(fs::read(&rlib).unwrap().starts_with(b"!<arch>\n"));
    let archive = fs::symlink_metadata(rlib).unwrap();
    let shared = fs::symlink_metadata(out.join("libprobe.so")).unwrap();
    assert_eq!((shared.dev(), shared.ino()), (archive.dev(), archive.ino()));
    assert_rejected_link(&mut client, &request, &reply);
    client.shutdown().unwrap();
}

fn reject_damaged_binary(name: &str, action: &str, length: Option<u64>) {
    let ws = Workspace::new(name);
    let src = ws.0.join("main.rs");
    fs::write(&src, "fn main() {}").unwrap();
    let out = ws.0.join("out");
    let flag = linker_after(
        &ws,
        &format!("test -x out/probe && test -s out/probe || exit 1\n{action}"),
    );
    let mut args = Vec::new();
    let request = CompileUnitRequest {
        out_dir: out.to_str().unwrap(),
        ..compile(&ws, &src, list(&["--crate-type=bin", &flag], &mut args))
    };
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let reply = client
        .request(&AdapterRequest::CompileUnit(request))
        .unwrap();
    let binary = out.join("probe");
    let meta = fs::symlink_metadata(&binary).unwrap();
    assert!(meta.is_file());
    if let Some(length) = length {
        assert_eq!(meta.len(), length);
        assert_ne!(meta.mode() & 0o111, 0);
    } else {
        assert_eq!(meta.mode() & 0o111, 0);
    }
    if length != Some(0) {
        assert!(fs::read(binary).unwrap().starts_with(b"\x7fELF"));
    }
    assert_rejected_link(&mut client, &request, &reply);
    client.shutdown().unwrap();
}

#[test]
fn pinned_link_rejects_an_empty_executable() {
    reject_damaged_binary("pinned-empty", ": > out/probe", Some(0));
}

#[test]
fn pinned_link_rejects_a_truncated_executable_with_intact_elf_headers() {
    reject_damaged_binary("pinned-truncated", "truncate -s 4096 out/probe", Some(4096));
}

#[test]
fn pinned_link_rejects_a_binary_without_execute_permission() {
    reject_damaged_binary("pinned-mode", "chmod a-x out/probe", None);
}

fn check_effective_execute_access(mode: u32) {
    let ws = Workspace::new(&format!("resolve-mode-{mode:o}"));
    let src = ws.0.join("main.rs");
    fs::write(&src, "fn main() {}").unwrap();
    let out = ws.0.join("out");
    let flag = linker_after(&ws, &format!("test -x out/probe\nchmod {mode:o} out/probe"));
    let mut args = Vec::new();
    let request = CompileUnitRequest {
        out_dir: out.to_str().unwrap(),
        ..compile(&ws, &src, list(&["--crate-type=bin", &flag], &mut args))
    };
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let reply = client
        .request(&AdapterRequest::CompileUnit(request))
        .unwrap();
    let binary = out.join("probe");
    let meta = fs::symlink_metadata(&binary).unwrap();
    assert!(meta.is_file());
    assert_eq!(meta.uid(), rustix::process::geteuid().as_raw());
    assert_eq!(meta.mode() & 0o777, mode);
    let access = std::process::Command::new("/usr/bin/test")
        .arg("-x")
        .arg(&binary)
        .status()
        .unwrap();
    if access.success() {
        assert!(
            matches!(&reply, AdapterResponse::Compiled(built) if built.success
                && built.artifacts.iter().any(|a| a.mandatory
                    && a.kind == ArtifactKind::Executable
                    && Path::new(&a.path) == binary)),
            "{reply:?}"
        );
    } else {
        assert_eq!(access.code(), Some(1));
        assert_rejected_link(&mut client, &request, &reply);
    }
    client.shutdown().unwrap();
}

#[test]
fn resolve_link_checks_effective_execute_access_for_0641_over_ipc() {
    check_effective_execute_access(0o641);
}

#[test]
fn resolve_link_checks_effective_execute_access_for_0655_over_ipc() {
    check_effective_execute_access(0o655);
}

#[test]
fn resolve_link_preserves_complete_pie_and_non_pie_executables_over_ipc() {
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    for (option, elf_type) in [("-pie", 3_u16), ("-no-pie", 2_u16)] {
        let ws = Workspace::new(&format!("resolve-elf{option}"));
        let src = ws.0.join("main.rs");
        fs::write(&src, "fn main() {}").unwrap();
        let out = ws.0.join("out");
        let flag = linker_flag(&ws);
        let link_arg = format!("-Clink-arg={option}");
        let mut args = Vec::new();
        let request = CompileUnitRequest {
            out_dir: out.to_str().unwrap(),
            ..compile(
                &ws,
                &src,
                list(&["--crate-type=bin", &flag, &link_arg], &mut args),
            )
        };
        let built = client.compile_unit(&request).unwrap();
        assert!(built.success, "{}", built.stderr);
        let path = out.join("probe");
        let bytes = fs::read(&path).unwrap();
        assert_eq!(&bytes[16..18], &elf_type.to_le_bytes());
        assert_eq!(built.artifacts.len(), 1);
        let binary = &built.artifacts[0];
        assert!(binary.mandatory && binary.kind == ArtifactKind::Executable);
        assert_eq!(Path::new(&binary.path), path);
        assert_eq!(binary.byte_len, bytes.len() as u64);
        assert_eq!(
            binary.digest,
            crate::adapter::SnapshotHash::hash_bytes(&bytes)
        );
    }
    client.shutdown().unwrap();
}

#[test]
fn third_link_rejects_a_dynamic_offset_distinct_from_the_load_mapping_over_ipc() {
    use std::os::unix::fs::FileExt;

    let ws = Workspace::new("third-dynamic-offset");
    let src = ws.0.join("lib.rs");
    fs::write(&src, "pub fn answer() -> u32 { 42 }").unwrap();
    let out = ws.0.join("out");
    let flag = linker_after(
        &ws,
        "if [ -f altered ]; then mv altered out/libprobe.so; fi",
    );
    let mut args = Vec::new();
    let request = CompileUnitRequest {
        out_dir: out.to_str().unwrap(),
        ..compile(&ws, &src, list(&["--crate-type=cdylib", &flag], &mut args))
    };
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let built = client.compile_unit(&request).unwrap();
    let path = out.join("libprobe.so");
    assert!(built.success, "{}", built.stderr);
    assert!(
        built.artifacts.iter().any(|a| {
            a.mandatory && a.kind == ArtifactKind::Other && Path::new(&a.path) == path
        })
    );

    let altered = ws.0.join("altered");
    fs::rename(&path, &altered).unwrap();
    let file = fs::File::options()
        .read(true)
        .write(true)
        .open(altered)
        .unwrap();
    let word = |offset| {
        let mut bytes = [0; 8];
        file.read_exact_at(&mut bytes, offset).unwrap();
        u64::from_le_bytes(bytes)
    };
    let mut header = [0; 64];
    file.read_exact_at(&mut header, 0).unwrap();
    assert_eq!(&header[..7], b"\x7fELF\x02\x01\x01");
    assert_eq!(&header[54..56], &56_u16.to_le_bytes());
    let start = word(32);
    let count = u64::from(u16::from_le_bytes([header[56], header[57]]));
    let mut programs = (0..count).map(|i| start + i * 56);
    let dynamic = programs
        .clone()
        .find(|&p| word(p) & 0xffff_ffff == 2)
        .unwrap();
    let offset = word(dynamic + 8);
    let address = word(dynamic + 16);
    let size = word(dynamic + 32);
    let load = programs
        .find(|&p| {
            word(p) & 0xffff_ffff == 1
                && word(p + 16) <= address
                && address + size <= word(p + 16) + word(p + 32)
        })
        .unwrap();
    let mapped = word(load + 8) + (address - word(load + 16));
    assert_eq!(offset, mapped);
    assert!((16..=65_536).contains(&size));
    let mut table = vec![0; usize::try_from(size).unwrap()];
    file.read_exact_at(&mut table, mapped).unwrap();
    let displaced = if mapped >= word(load + 8) + 16 {
        mapped - 16
    } else {
        mapped + 16
    };
    assert!(displaced + size <= word(load + 8) + word(load + 32));
    file.write_all_at(&table, displaced).unwrap();
    file.write_all_at(&displaced.to_le_bytes(), dynamic + 8)
        .unwrap();

    let reply = client
        .request(&AdapterRequest::CompileUnit(request))
        .unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().ino(),
        file.metadata().unwrap().ino()
    );
    assert_eq!(word(dynamic + 8), displaced);
    assert_eq!(word(dynamic + 16), address);
    assert!((0..size / 8).any(|i| word(mapped + i * 8) != word(displaced + i * 8)));
    assert_rejected_link(&mut client, &request, &reply);
    client.shutdown().unwrap();
}

fn reject_pie_as_cdylib(name: &str, flags: &[&str]) {
    let ws = Workspace::new(name);
    let src = ws.0.join("lib.rs");
    fs::write(&src, "pub fn answer() -> u32 { 42 }").unwrap();
    fs::write(ws.0.join("main.c"), "int main(void) { return 0; }").unwrap();
    let status = std::process::Command::new("/usr/bin/cc")
        .current_dir(&ws.0)
        .args(["-fPIE", "-pie", "main.c", "-o", "replacement"])
        .args(flags)
        .status()
        .unwrap();
    assert!(status.success());
    let pie = ws.0.join("replacement");
    let before = fs::symlink_metadata(&pie).unwrap();
    let bytes = fs::read(&pie).unwrap();
    assert!(bytes.starts_with(b"\x7fELF"));
    assert_eq!(&bytes[16..18], &3_u16.to_le_bytes());
    let out = ws.0.join("out");
    let flag = linker_after(
        &ws,
        "mv out/libprobe.so linked.so\nmv replacement out/libprobe.so",
    );
    let mut args = Vec::new();
    let request = CompileUnitRequest {
        out_dir: out.to_str().unwrap(),
        ..compile(&ws, &src, list(&["--crate-type=cdylib", &flag], &mut args))
    };
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let reply = client
        .request(&AdapterRequest::CompileUnit(request))
        .unwrap();
    assert!(
        fs::read(ws.0.join("linked.so"))
            .unwrap()
            .starts_with(b"\x7fELF")
    );
    let after = fs::symlink_metadata(out.join("libprobe.so")).unwrap();
    assert_eq!((after.dev(), after.ino()), (before.dev(), before.ino()));
    assert_rejected_link(&mut client, &request, &reply);
    client.shutdown().unwrap();
}

#[test]
fn resolve_link_rejects_a_real_pie_substituted_for_a_cdylib_over_ipc() {
    reject_pie_as_cdylib("resolve-pie-cdylib", &[]);
}

#[test]
fn resolve_link_rejects_pie_flags_even_without_interpreter_or_entry_over_ipc() {
    reject_pie_as_cdylib(
        "resolve-pie-flags",
        &["-nostdlib", "-Wl,--no-dynamic-linker,-e,0"],
    );
}

#[test]
fn pinned_link_does_not_claim_a_linker_created_cgu_neighbor() {
    let ws = Workspace::new("pinned-neighbor");
    let src = ws.0.join("main.rs");
    fs::write(&src, "fn main() {}").unwrap();
    let out = ws.0.join("out");
    let flag = linker_after(&ws, "printf notes > out/probe.notes.rcgu.o");
    let mut args = Vec::new();
    let request = CompileUnitRequest {
        out_dir: out.to_str().unwrap(),
        ..compile(&ws, &src, list(&["--crate-type=bin", &flag], &mut args))
    };
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let built = client.compile_unit(&request).unwrap();
    assert!(built.success, "{}", built.stderr);
    assert_eq!(fs::read(out.join("probe.notes.rcgu.o")).unwrap(), b"notes");
    assert_eq!(built.artifacts.len(), 1, "{:?}", built.artifacts);
    let executable = &built.artifacts[0];
    assert_eq!(Path::new(&executable.path), out.join("probe"));
    assert_eq!(executable.kind, ArtifactKind::Executable);
    assert!(executable.mandatory);
    client.shutdown().unwrap();
}

#[test]
fn emission_mir_only_reports_the_binary_crates_mir_body_without_linking_over_ipc() {
    let ws = Workspace::new("emission-mir-only");
    let src = ws.0.join("main.rs");
    fs::write(
        &src,
        "fn crabinary_mir_marker() -> u32 { 731 }
         fn main() { let _ = crabinary_mir_marker(); }",
    )
    .unwrap();
    let out = ws.0.join("out");
    let mut args = Vec::new();
    let request = CompileUnitRequest {
        out_dir: out.to_str().unwrap(),
        emit_kind: "mir",
        ..compile(&ws, &src, list(&["--crate-type=bin"], &mut args))
    };
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let built = client.compile_unit(&request).unwrap();
    assert!(built.success, "{}", built.stderr);
    let path = out.join("probe.mir");
    assert!(path.is_file(), "{path:?}: {:?}", built.artifacts);
    let mir = fs::read_to_string(&path).unwrap();
    assert!(mir.contains("fn crabinary_mir_marker() -> u32 {"));
    assert!(mir.contains("_0 = const 731_u32;"));
    assert!(
        built.artifacts.iter().any(|a| {
            a.mandatory && a.kind == ArtifactKind::Other && Path::new(&a.path) == path
        })
    );
    assert!(!out.join("probe").exists());
    client.shutdown().unwrap();
}

#[test]
fn emission_blocked_mir_write_prevents_linking_over_ipc() {
    let ws = Workspace::new("emission-blocked-mir-write");
    let src = ws.0.join("main.rs");
    fs::write(&src, "fn main() {}").unwrap();
    let out = ws.0.join("out");
    let blocked = out.join("probe.mir.mir");
    let target = Path::new("missing/target.mir");
    fs::create_dir_all(&out).unwrap();
    std::os::unix::fs::symlink(target, &blocked).unwrap();
    let mut args = Vec::new();
    let flags = ["--crate-type=bin", "-Cextra-filename=.mir.mir"];
    let request = CompileUnitRequest {
        out_dir: out.to_str().unwrap(),
        emit_kind: "link,mir",
        ..compile(&ws, &src, list(&flags, &mut args))
    };
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let reply = client
        .request(&AdapterRequest::CompileUnit(request))
        .unwrap();
    match &reply {
        AdapterResponse::Error { code: 1, .. } => {}
        AdapterResponse::Compiled(failed) => {
            assert_eq!(failed.unit_id, request.unit_id);
            assert!(!failed.success && failed.exit_code != 0, "{failed:?}");
            assert_eq!(failed.artifacts, []);
        }
        _ => panic!("expected MIR write failure, got {reply:?}"),
    }
    assert!(!out.join("probe.mir").try_exists().unwrap());
    assert_eq!(fs::read_link(&blocked).unwrap(), target);
    assert!(!out.join("missing").try_exists().unwrap());
    assert!(!out.join(target).try_exists().unwrap());
    assert_eq!(client.ping(44).unwrap(), 44);
    client.shutdown().unwrap();
}

#[test]
fn emission_link_and_neighbors_cannot_replace_a_requested_file_over_ipc() {
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    for (kind, ext, expected) in [
        ("llvm-ir", "ll", ArtifactKind::Other),
        ("mir", "mir", ArtifactKind::Other),
        ("llvm-bc", "bc", ArtifactKind::Other),
        ("asm", "s", ArtifactKind::Other),
        ("dep-info", "d", ArtifactKind::DepInfo),
        ("obj", "o", ArtifactKind::Object),
        ("metadata", "rmeta", ArtifactKind::Rmeta),
    ] {
        let ws = Workspace::new("emission-link");
        let src = ws.0.join("main.rs");
        fs::write(&src, "fn main() { println!(\"linked\"); }").unwrap();
        let out = ws.0.join("out");
        let mut args = Vec::new();
        let emit = format!("link,{kind}");
        let request = CompileUnitRequest {
            out_dir: out.to_str().unwrap(),
            emit_kind: &emit,
            ..compile(
                &ws,
                &src,
                list(
                    &[
                        "--crate-type=bin",
                        &format!("-Cextra-filename=.{ext}.{ext}"),
                        &linker_flag(&ws),
                    ],
                    &mut args,
                ),
            )
        };
        let executable = out.join(format!("probe.{ext}"));
        let name = if kind == "metadata" {
            "libprobe.rmeta.rmeta.rmeta".to_owned()
        } else {
            format!("probe.{ext}.{ext}")
        };
        let companion = out.join(&name);
        let built = client.compile_unit(&request).unwrap();
        assert!(built.success, "{kind}: {}", built.stderr);
        for (path, ty) in [
            (&executable, ArtifactKind::Executable),
            (&companion, expected),
        ] {
            assert!(path.is_file(), "{path:?}");
            assert!(
                built.artifacts.iter().any(|a| {
                    Path::new(&a.path) == path
                        && a.kind == ty
                        && a.mandatory == (ty != ArtifactKind::DepInfo)
                }),
                "{kind}: {:?}",
                built.artifacts
            );
        }
        fs::rename(&out, ws.0.join("control")).unwrap();
        fs::write(ws.0.join("victim"), format!("{name}\n")).unwrap();
        let neighbor = if matches!(kind, "llvm-ir" | "mir") {
            String::new()
        } else {
            format!("probe.{ext}.neighbor.rcgu.{ext}")
        };
        fs::write(ws.0.join("decoy"), format!("{neighbor}\n")).unwrap();
        let reply = client
            .request(&AdapterRequest::CompileUnit(request))
            .unwrap();
        assert!(!companion.exists() && ws.0.join("lost").is_file(), "{kind}");
        assert_eq!(
            std::process::Command::new(&executable)
                .output()
                .unwrap()
                .stdout,
            b"linked\n"
        );
        if kind == "llvm-ir" {
            let ir = fs::read_to_string(ws.0.join("lost")).unwrap();
            assert!(
                ir.lines()
                    .any(|line| line.starts_with("define ") && line.contains("@main("))
            );
            let mut candidates = out
                .read_dir()
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|path| path.extension().is_some_and(|suffix| suffix == "ll"));
            assert_eq!(candidates.next().as_ref(), Some(&executable));
            assert_eq!(candidates.next(), None);
        }
        if !neighbor.is_empty() {
            assert!(out.join(neighbor).is_file());
        }
        assert!(
            matches!(reply, AdapterResponse::Error { code: 1, .. }),
            "{kind}: {reply:?}"
        );
        assert_eq!(client.ping(42).unwrap(), 42);
    }
    client.shutdown().unwrap();
}

#[test]
fn emission_link_requires_each_codegen_unit_not_just_one_ir_file_over_ipc() {
    let ws = Workspace::new("emission-cgu");
    let src = ws.0.join("main.rs");
    fs::write(
        &src,
        "mod a { #[inline(never)] pub fn add(x: u32) -> u32 { x + 1 } }
         mod b { #[inline(never)] pub fn twice(x: u32) -> u32 { x * 2 } }
         fn main() { assert_eq!(b::twice(a::add(2)), 6); }",
    )
    .unwrap();
    let out = ws.0.join("out");
    let mut args = Vec::new();
    let request = CompileUnitRequest {
        out_dir: out.to_str().unwrap(),
        emit_kind: "link,llvm-ir",
        ..compile(
            &ws,
            &src,
            list(&["-Ccodegen-units=8", &linker_flag(&ws)], &mut args),
        )
    };
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let built = client.compile_unit(&request).unwrap();
    assert!(built.success, "{}", built.stderr);
    let ir: Vec<_> = out
        .read_dir()
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "ll"))
        .collect();
    assert!(ir.len() > 1);
    for path in &ir {
        assert!(built.artifacts.iter().any(|a| {
            a.mandatory && a.kind == ArtifactKind::Other && Path::new(&a.path) == path
        }));
    }
    let victim = ir[0].file_name().unwrap().to_str().unwrap();
    fs::write(ws.0.join("victim"), format!("{victim}\n")).unwrap();
    fs::write(ws.0.join("decoy"), "probe.neighbor.rcgu.ll\n").unwrap();
    fs::rename(&out, ws.0.join("control")).unwrap();
    let reply = client
        .request(&AdapterRequest::CompileUnit(request))
        .unwrap();
    assert!(
        std::process::Command::new(out.join("probe"))
            .status()
            .unwrap()
            .success()
    );
    assert!(!ir[0].exists() && ir[1].is_file());
    assert!(out.join("probe.neighbor.rcgu.ll").is_file());
    assert!(
        matches!(reply, AdapterResponse::Error { code: 1, .. }),
        "{reply:?}"
    );
    assert_eq!(client.ping(43).unwrap(), 43);
    client.shutdown().unwrap();
}

#[test]
fn boundary_link_requires_every_effective_crate_output_over_ipc() {
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    for (flags, attributes, victim) in [
        (&["--crate-type=rlib,cdylib"][..], "", "libprobe_v2.so"),
        (
            &["--crate-type", "rlib", "--crate-type", "cdylib"],
            "",
            "libprobe_v2.rlib",
        ),
        (
            &[],
            "#![crate_type = \"rlib\"]\n#![crate_type = \"cdylib\"]",
            "libprobe_v2.so",
        ),
    ] {
        let ws = Workspace::new("link-set");
        let src = ws.0.join("lib.rs");
        fs::write(
            &src,
            format!("{attributes}\npub fn answer() -> u32 {{ 42 }}"),
        )
        .unwrap();
        let linker_flag = linker_flag(&ws);
        let mut options = flags.to_vec();
        options.extend(["-Cextra-filename=_v2", &linker_flag]);
        let mut args = Vec::new();
        let out = ws.0.join("out");
        let request = CompileUnitRequest {
            out_dir: out.to_str().unwrap(),
            ..compile(&ws, &src, list(&options, &mut args))
        };
        let built = client.compile_unit(&request).unwrap();
        assert!(built.success, "{flags:?}: {}", built.stderr);
        let rlib = out.join("libprobe_v2.rlib");
        let shared = out.join("libprobe_v2.so");
        let expected = [(&rlib, ArtifactKind::Rlib), (&shared, ArtifactKind::Other)];
        for (path, kind) in expected {
            assert!(path.is_file());
            assert!(
                built
                    .artifacts
                    .iter()
                    .any(|a| { a.mandatory && a.kind == kind && Path::new(&a.path) == path })
            );
        }
        let control = ws.0.join("control");
        fs::rename(&out, &control).unwrap();
        fs::create_dir(&out).unwrap();
        fs::copy(control.join("libprobe_v2.so"), out.join("libprobe.so")).unwrap();
        fs::write(ws.0.join("victim"), format!("{victim}\n")).unwrap();
        let reply = client
            .request(&AdapterRequest::CompileUnit(request))
            .unwrap();
        let missing = out.join(victim);
        let lost = ws.0.join("lost");
        assert!(!missing.exists());
        for (path, magic) in [(&rlib, &b"!<arch>\n"[..]), (&shared, b"\x7fELF")] {
            let actual = if path == &missing { &lost } else { path };
            assert!(fs::read(actual).unwrap().starts_with(magic));
        }
        assert!(out.join("libprobe_v2.a").is_file());
        assert!(
            matches!(reply, AdapterResponse::Error { code: 1, .. }),
            "{flags:?}: {reply:?}"
        );
        assert_eq!(client.ping(41).unwrap(), 41);
        let checked = client
            .compile_unit(&CompileUnitRequest {
                emit_kind: "metadata",
                check_only: true,
                ..request
            })
            .unwrap();
        assert!(checked.success, "{}", checked.stderr);
        assert_eq!(checked.artifacts.len(), 1);
        assert_eq!(checked.artifacts[0].kind, ArtifactKind::Rmeta);
    }
    client.shutdown().unwrap();
}

#[test]
fn boundary_test_link_needs_the_harness_not_a_library_neighbor() {
    let ws = Workspace::new("link-harness");
    let src = ws.0.join("lib.rs");
    fs::write(
        &src,
        "#![crate_type = \"rlib\"]\n#![crate_type = \"cdylib\"]\n#[test] fn works() {}",
    )
    .unwrap();
    let out = ws.0.join("out");
    let mut args = Vec::new();
    let request = CompileUnitRequest {
        out_dir: out.to_str().unwrap(),
        ..compile(
            &ws,
            &src,
            list(
                &["--test", "-Cextra-filename=_v2", &linker_flag(&ws)],
                &mut args,
            ),
        )
    };
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let built = client.compile_unit(&request).unwrap();
    assert!(built.success, "{}", built.stderr);
    let harness = out.join("probe_v2");
    assert_eq!(built.artifacts.len(), 1);
    assert_eq!(built.artifacts[0].kind, ArtifactKind::Executable);
    assert_eq!(Path::new(&built.artifacts[0].path), harness);
    fs::remove_file(&harness).unwrap();
    fs::write(ws.0.join("victim"), "probe_v2\n").unwrap();
    let reply = client
        .request(&AdapterRequest::CompileUnit(request))
        .unwrap();
    assert!(!harness.exists());
    assert!(
        std::process::Command::new(ws.0.join("lost"))
            .arg("--exact")
            .arg("works")
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(out.join("libprobe_v2.a").is_file());
    assert!(
        matches!(reply, AdapterResponse::Error { code: 1, .. }),
        "{reply:?}"
    );
    client.shutdown().unwrap();
}
