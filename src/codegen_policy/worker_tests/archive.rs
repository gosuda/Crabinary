use std::fs;
use std::path::Path;
use std::process::Command;

use super::{
    Workspace, adapter_binary, archive_linker, assert_archive_error, compile, list,
    reject_damaged_rlib,
};
use crate::adapter::{AdapterRequest, ArtifactKind, CompileUnitRequest};
use crate::codegen_policy::AdapterClient;

fn assert_retained_members(root: &Path, damaged: &[u8], expected: &str) {
    let table = Command::new("/usr/bin/ar")
        .current_dir(root)
        .args(["t", "out/libprobe.rlib"])
        .output()
        .unwrap();
    assert!(table.status.success(), "{table:?}");
    assert_eq!(table.stdout, expected.as_bytes());
    for name in expected.lines() {
        let original = fs::read(root.join(name)).unwrap();
        assert_ne!(original, [] as [u8; 0]);
        assert!(damaged.windows(original.len()).any(|part| part == original));
    }
}

fn pinned_rustc(root: &Path) -> impl Fn() -> Command + '_ {
    let rustc = move || {
        let mut command = Command::new("rustc");
        command
            .current_dir(root)
            .env("RUSTUP_TOOLCHAIN", "1.100.1-x86_64-unknown-linux-gnu")
            .env("RUSTUP_AUTO_INSTALL", "0");
        command
    };
    let version = rustc().arg("--version").output().unwrap();
    assert!(version.status.success(), "{version:?}");
    assert!(version.stdout.starts_with(b"rustc 1.100.1 "));
    rustc
}

fn consumer_error(root: &Path) -> String {
    fs::write(
        root.join("caller.rs"),
        r#"fn main() { println!("{}", probe::answer()); }"#,
    )
    .unwrap();
    let rustc = pinned_rustc(root);
    let build = |dir: &str| {
        rustc()
            .args([
                "--edition=2024",
                "-Clinker=/usr/bin/cc",
                "caller.rs",
                "--extern",
            ])
            .arg(format!("probe={dir}/libprobe.rlib"))
            .arg("-o")
            .arg(format!("caller-{dir}"))
            .output()
            .unwrap()
    };
    let control = build("control");
    assert!(control.status.success(), "{control:?}");
    let run = Command::new(root.join("caller-control"))
        .current_dir(root)
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"42\n");
    let broken = build("out");
    assert_eq!(broken.status.code(), Some(1), "{broken:?}");
    String::from_utf8(broken.stderr).unwrap()
}

#[test]
fn third_ipc_rejects_rlib_with_only_original_metadata() {
    reject_damaged_rlib(
        "third-rlib-metadata-only",
        r"/usr/bin/ar x out/libprobe.rlib lib.rmeta
    /usr/bin/mv out/libprobe.rlib original.rlib
    /usr/bin/ar crs out/libprobe.rlib lib.rmeta",
        |root, damaged| {
            assert_retained_members(root, damaged, "lib.rmeta\n");
            let error = consumer_error(root);
            assert!(
                (error.contains("undefined") && error.contains("answer"))
                    || error.contains("lib.rmeta-link")
                    || (error.contains("probe") && error.contains("link metadata")),
                "{error}"
            );
        },
    );
}

#[test]
fn third_ipc_rejects_rlib_with_link_metadata_but_no_codegen_object() {
    reject_damaged_rlib(
        "third-rlib-no-codegen",
        r#"/usr/bin/ar x out/libprobe.rlib
    set -- *.rcgu.o
    test "$#" -eq 1
    /usr/bin/mv "$1" removed.o
    /usr/bin/ar d out/libprobe.rlib "$1""#,
        |root, damaged| {
            assert_retained_members(root, damaged, "lib.rmeta\nlib.rmeta-link\n");
            let removed = fs::read(root.join("removed.o")).unwrap();
            assert!(removed.starts_with(b"\x7fELF"));
            assert!(!damaged.windows(removed.len()).any(|part| part == removed));
            let error = consumer_error(root);
            assert!(
                error.contains("undefined") && error.contains("answer"),
                "{error}"
            );
        },
    );
}

#[test]
fn third_ipc_rejects_single_version_byte_change_in_rlib_metadata() {
    reject_damaged_rlib(
        "third-rlib-version",
        r"/usr/bin/mv out/libprobe.rlib original.rlib
    LC_ALL=C /usr/bin/sed '0,/rustc 1\.100\.1/s//rustc 1.100.2/' original.rlib > out/libprobe.rlib
    /usr/bin/ar x out/libprobe.rlib lib.rmeta
    /usr/bin/objcopy --dump-section .rmeta=section lib.rmeta",
        |root, damaged| {
            let mut original = fs::read(root.join("original.rlib")).unwrap();
            let version = b"rustc 1.100.1";
            let start = original
                .windows(version.len())
                .position(|part| part == version)
                .unwrap();
            original[start + version.len() - 1] = b'2';
            assert_eq!(original.len(), damaged.len());
            assert!(original == damaged);
            let section = fs::read(root.join("section")).unwrap();
            assert!(
                section
                    .windows(version.len())
                    .any(|s| s == b"rustc 1.100.2")
            );
            let error = consumer_error(root);
            assert!(
                error.contains("E0514") && error.contains("probe"),
                "{error}"
            );
        },
    );
}

fn run(root: &Path, program: &str, args: &[&str]) -> Vec<u8> {
    let output = Command::new(root.join(program))
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{program} {args:?}: {output:?}");
    output.stdout
}

fn staticlib_table(root: &Path) -> String {
    String::from_utf8(run(root, "/usr/bin/ar", &["t", "out/libprobe.a"])).unwrap()
}

fn check_staticlib(root: &Path, collision: Option<&str>, native: &[u8]) -> String {
    let table = staticlib_table(root);
    let cgu = table
        .lines()
        .find(|name| name.starts_with("probe.") && name.ends_with("-cgu.0.rcgu.o"))
        .unwrap();
    let copies = table.lines().filter(|&name| name == cgu).count();
    if let Some(expected) = collision {
        assert_eq!(cgu, expected);
        assert_eq!(copies, 2);
        run(root, "/usr/bin/ar", &["xN", "1", "out/libprobe.a", cgu]);
        let local = fs::read(root.join(cgu)).unwrap();
        assert!(local.starts_with(b"\x7fELF") && local != native);
        run(root, "/usr/bin/ar", &["xN", "2", "out/libprobe.a", cgu]);
        assert!(fs::read(root.join(cgu)).unwrap() == native);
    } else {
        assert_eq!(copies, 1);
        assert!(run(root, "/usr/bin/ar", &["p", "out/libprobe.a", "extra.o"]) == native);
    }
    run(
        root,
        "/usr/bin/cc",
        &["caller.c", "out/libprobe.a", "-o", "caller"],
    );
    run(root, "caller", &[]);
    cgu.to_owned()
}

fn prepare_native_fixture(root: &Path) -> Vec<u8> {
    fs::write(
        root.join("extra.c"),
        "int native_answer(void) { return 17; }",
    )
    .unwrap();
    fs::write(
        root.join("caller.c"),
        "int rust_answer(void); int native_answer(void);
int main(void) { return rust_answer() != 42 || native_answer() != 17; }",
    )
    .unwrap();
    run(root, "/usr/bin/cc", &["-c", "extra.c", "-o", "extra.o"]);
    fs::read(root.join("extra.o")).unwrap()
}

#[test]
fn third_ipc_staticlib_accepts_a_native_namesake_but_still_requires_the_real_cgu() {
    let ws = Workspace::new("third-staticlib-native-namesake");
    let root = &ws.0;
    let src = root.join("lib.rs");
    fs::write(
        &src,
        r#"#[unsafe(no_mangle)] pub extern "C" fn rust_answer() -> i32 { 42 }"#,
    )
    .unwrap();
    let native = prepare_native_fixture(root);
    let flag = archive_linker(
        &ws,
        "libprobe.a",
        r#"IFS= read -r name < victim
    /usr/bin/ar dN 1 out/libprobe.a "$name""#,
    );
    let out = root.join("out");
    let mut args = Vec::new();
    let request = CompileUnitRequest {
        out_dir: out.to_str().unwrap(),
        ..compile(
            &ws,
            &src,
            list(
                &[
                    "--crate-type=staticlib,cdylib",
                    &format!("-Lnative={}", ws.path()),
                    "-lstatic=extra",
                    &flag,
                ],
                &mut args,
            ),
        )
    };
    let rustc = pinned_rustc(root);
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let archive = out.join("libprobe.a");
    let mut compare_builds = |collision: Option<&str>| {
        run(
            root,
            "/usr/bin/ar",
            &["crs", "libextra.a", collision.unwrap_or("extra.o")],
        );
        let reference = rustc()
            .arg(request.crate_root)
            .args([
                "--crate-name",
                request.crate_name,
                "--out-dir",
                request.out_dir,
                "--emit",
                request.emit_kind,
            ])
            .args(request.rustc_args.iter())
            .output()
            .unwrap();
        assert!(reference.status.success(), "{reference:?}");
        let cgu = check_staticlib(root, collision, &native);
        fs::remove_dir_all(&out).unwrap();
        let built = client.compile_unit(&request).unwrap();
        assert!(built.success, "{}", built.stderr);
        assert!(built.artifacts.iter().any(|a| a.mandatory
            && a.kind == ArtifactKind::Other
            && Path::new(&a.path) == archive));
        assert_eq!(check_staticlib(root, collision, &native), cgu);
        cgu
    };
    let cgu = compare_builds(None);
    fs::remove_dir_all(&out).unwrap();
    fs::remove_file(root.join("libextra.a")).unwrap();
    fs::rename(root.join("extra.o"), root.join(&cgu)).unwrap();
    compare_builds(Some(&cgu));

    let intact = staticlib_table(root);
    fs::rename(&out, root.join("control")).unwrap();
    fs::write(root.join("victim"), format!("{cgu}\n")).unwrap();
    let reply = client
        .request(&AdapterRequest::CompileUnit(request))
        .unwrap();
    assert_eq!(
        staticlib_table(root),
        intact.replacen(&format!("{cgu}\n"), "", 1)
    );
    assert_eq!(
        run(root, "/usr/bin/ar", &["p", "out/libprobe.a", &cgu]),
        native
    );
    assert!(
        fs::read(out.join("libprobe.so"))
            .unwrap()
            .starts_with(b"\x7fELF")
    );
    assert_archive_error(&reply, "StaticLib", &archive);
    assert_eq!(client.ping(73).unwrap(), 73);
    client.shutdown().unwrap();
}
