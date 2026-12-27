use super::*;
use std::os::unix::fs::PermissionsExt;

#[test]
fn a_passing_executable_passes() {
    check_passing();
}

#[test]
fn a_failing_executable_fails() {
    check_failing();
}

#[test]
fn a_pass_on_rerun_is_unstable() {
    check_unstable();
}

#[test]
fn a_truncated_stream_is_a_tool_error() {
    check_bad_input();
}

#[test]
fn a_run_dir_match_requires_a_path_boundary() {
    check_run_dir_match();
}

#[test]
fn a_survivor_is_detected_killed_and_failed() {
    check_survivor();
}

fn check_passing() {
    let (scratch, stream) = fixture("pass");
    assert!(run_stream(stream.as_bytes()).is_ok());
    drop(scratch);
}

fn check_failing() {
    let (scratch, stream) = fixture("fail");
    let failure = run_stream(stream.as_bytes()).unwrap_err();
    assert_eq!(failure.code, 1);
    assert_eq!(failure.message, "failed");
    drop(scratch);
}

fn check_unstable() {
    let (scratch, stream) = fixture("unstable");
    let failure = run_stream(stream.as_bytes()).unwrap_err();
    assert_eq!(failure.code, 1);
    assert_eq!(failure.message, "unstable");
    drop(scratch);
}

fn check_bad_input() {
    let (_scratch, stream) = fixture("pass");
    let failure = run_stream(&stream.as_bytes()[..stream.len() / 2]).unwrap_err();
    assert_eq!(failure.code, 2);
    assert_eq!(failure.message, "infrastructure");
}

fn check_run_dir_match() {
    let run_dir = "/tmp/gate-run-1";
    assert!(super::supervise::names_run_dir(
        b"TMPDIR=/tmp/gate-run-1\0PATH=/bin",
        run_dir.as_bytes()
    ));
    assert!(super::supervise::names_run_dir(
        b"TMPDIR=/tmp/gate-run-1/subdir\0",
        run_dir.as_bytes()
    ));
    assert!(!super::supervise::names_run_dir(
        b"TMPDIR=/tmp/gate-run-10\0",
        run_dir.as_bytes()
    ));
    assert!(!super::supervise::names_run_dir(
        b"TMPDIR=/tmp/gate-run-1x\0",
        run_dir.as_bytes()
    ));
    assert!(!super::supervise::names_run_dir(
        b"/tmp/gate-run-1=other\0",
        run_dir.as_bytes()
    ));
    assert!(!super::supervise::names_run_dir(
        b"TMPDIR=/tmp/gate-run-1\0PATH=/bin",
        b""
    ));
}

fn check_survivor() {
    let (scratch, stream) = fixture("survivor");
    let failure = run_stream(stream.as_bytes()).unwrap_err();
    assert_eq!(failure.code, 1);
    assert_eq!(failure.message, "failed");
    let pid_file = scratch.path().join("survivor-pid");
    let pid_text = std::fs::read_to_string(&pid_file).unwrap();
    assert_eq!(pid_text.lines().count(), 2);
    for pid in pid_text.lines() {
        assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
    }
    drop(scratch);
}

fn fixture(behavior: &str) -> (crate::fixture::Scratch, String) {
    let scratch = crate::fixture::Scratch::new();
    let script = scratch.path().join("fake-test");
    std::fs::write(&script, script_source(behavior)).unwrap();
    let mut permissions = std::fs::metadata(&script).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script, permissions).unwrap();
    scratch.write(
        "Cargo.toml",
        "[package]\nname = \"fake\"\nversion = \"0.1.0\"\n[workspace]\n",
    );
    scratch.write("src/lib.rs", "");
    let manifest = scratch.path().join("Cargo.toml");
    let stream = format!(
        "{{\"reason\":\"compiler-artifact\",\"package_id\":\"fake 0.1.0 (path+file:///fake)\",\"manifest_path\":\"{}\",\"executable\":\"{}\",\"target\":{{\"kind\":[\"test\"],\"name\":\"fake\"}},\"profile\":{{\"test\":true}}}}\n{{\"reason\":\"build-finished\",\"success\":true}}\n",
        manifest.display(),
        script.display()
    );
    (scratch, stream)
}

fn script_source(behavior: &str) -> String {
    format!(
        "#!/bin/sh\nfor a in \"$@\"; do\n  if [ \"$a\" = \"--list\" ]; then printf 'alpha: test\\nprop_one: test\\n'; exit 0; fi\ndone\ncount_file=\"$(dirname \"$0\")/count\"\ncount=0\n[ -f \"$count_file\" ] && count=$(cat \"$count_file\")\ncount=$((count + 1))\nprintf %s \"$count\" > \"$count_file\"\ncase \"{behavior}\" in\n  pass) echo \"test alpha ... ok\"; echo \"test prop_one ... ok\"; exit 0 ;;\n  fail) echo \"test alpha ... FAILED\"; echo \"test prop_one ... FAILED\"; exit 101 ;;\n  unstable) if [ \"$count\" -eq 1 ]; then echo \"test alpha ... FAILED\"; exit 101; fi; echo \"test alpha ... ok\"; exit 0 ;;\n  alone) if [ \"$count\" -eq 1 ]; then echo \"test alpha ... FAILED\"; echo \"test beta - should panic ... FAILED\"; exit 101; fi; echo \"$*\" >> \"$(dirname \"$0\")/alone-args\"; exit 0 ;;\n  environment) printf '%s\\n' \"$CARGO\" \"$CARGO_PKG_NAME $CARGO_PKG_VERSION\" \"$LD_LIBRARY_PATH\" > \"$(dirname \"$0\")/environment\"; exit 0 ;;\n  survivor) pid_file=\"$(dirname \"$0\")/survivor-pid\"; if [ \"$count\" -eq 1 ]; then for n in 1 2; do setsid sh -c 'cd /; echo $$ >> \"$1\"; exec sleep 60' sh \"$pid_file\" & done; fi; echo \"test alpha ... ok\"; echo \"test prop_one ... ok\"; exit 0 ;;\nesac\n"
    )
}

#[test]
fn build_script_variables_reach_the_executable_without_out_dir() {
    check_build_script_env();
}

fn check_build_script_env() {
    let stream = concat!(
        r#"{"reason":"build-script-executed","package_id":"a","env":[["KEY","v"],["OUT_DIR","/o"]]}"#,
        "\n",
        r#"{"reason":"compiler-artifact","package_id":"a","manifest_path":"/a/Cargo.toml","target":{"name":"t","kind":["test"]},"profile":{"test":true},"executable":"/t"}"#,
        "\n",
        r#"{"reason":"build-finished","success":true}"#,
    );
    let built = super::parse::parse_stream(stream.as_bytes()).unwrap();
    assert_eq!(built[0].script_env, [("KEY".to_owned(), "v".to_owned())]);
}

#[test]
fn each_failed_test_is_rerun_alone() {
    check_rerun_alone();
}

fn check_rerun_alone() {
    let (scratch, stream) = fixture("alone");
    let failure = run_stream(stream.as_bytes()).unwrap_err();
    assert_eq!(failure.message, "unstable");
    let log = std::fs::read_to_string(scratch.path().join("alone-args")).unwrap();
    assert_eq!(log, "--exact alpha\n--exact beta\n--exact prop_one\n");
}

#[test]
fn test_executables_get_the_cargo_environment() {
    check_cargo_environment();
}

fn check_cargo_environment() {
    let (scratch, stream) = fixture("environment");
    assert!(run_stream(stream.as_bytes()).is_ok());
    let seen = std::fs::read_to_string(scratch.path().join("environment")).unwrap();
    let lines: Vec<&str> = seen.lines().collect();
    assert!(lines[0].ends_with("/bin/cargo"));
    assert_eq!(lines[1], "fake 0.1.0");
    assert!(lines[2].contains("/rustlib/x86_64-unknown-linux-gnu/lib"));
}

#[test]
fn native_directories_below_the_artifact_root_reach_new_layout_tests_first() {
    check_new_layout_native_path();
}

fn target_artifact_root() -> std::path::PathBuf {
    crate::cargo_compat::artifact_root(&std::env::current_exe().unwrap()).unwrap()
}

fn unique_test_path(root: &std::path::Path, name: &str) -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    root.join(format!("gate-test-{}-{n}-{name}", std::process::id()))
}

fn write_executable(directory: &std::path::Path) -> std::path::PathBuf {
    std::fs::create_dir_all(directory).unwrap();
    let script = directory.join("fake-test");
    std::fs::write(&script, script_source("environment")).unwrap();
    let mut permissions = std::fs::metadata(&script).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script, permissions).unwrap();
    script
}

fn stream_with_native(native: &std::path::Path, executable: &std::path::Path) -> String {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    format!(
        "{{\"reason\":\"build-script-executed\",\"package_id\":\"gate 0.1.0 (path+file:///gate)\",\"linked_paths\":[\"native={}\"],\"env\":[]}}\n{{\"reason\":\"compiler-artifact\",\"package_id\":\"gate 0.1.0 (path+file:///gate)\",\"manifest_path\":\"{}\",\"executable\":\"{}\",\"target\":{{\"kind\":[\"test\"],\"name\":\"gate\"}},\"profile\":{{\"test\":true}}}}\n{{\"reason\":\"build-finished\",\"success\":true}}\n",
        native.display(),
        manifest.display(),
        executable.display()
    )
}

fn library_paths(environment_file: &std::path::Path) -> Vec<std::path::PathBuf> {
    let seen = std::fs::read_to_string(environment_file).unwrap();
    let search = seen.lines().nth(2).unwrap();
    std::env::split_paths(std::ffi::OsStr::new(search)).collect()
}

fn check_new_layout_native_path() {
    let artifact_root = target_artifact_root();
    let unit_out = unique_test_path(&artifact_root.join("build/fake"), "unit").join("out");
    let script = write_executable(&unit_out);
    let native = unique_test_path(&artifact_root, "native");
    std::fs::create_dir_all(&native).unwrap();
    let stream = stream_with_native(&native, &script);

    assert!(run_stream(stream.as_bytes()).is_ok());
    let paths = library_paths(&unit_out.join("environment"));
    assert_eq!(paths[0], native);
    assert_eq!(paths[1], artifact_root);
}

#[test]
fn separate_build_and_target_dirs_keep_the_target_artifact_root() {
    check_split_build_target_root();
}

fn check_split_build_target_root() {
    let artifact_root = target_artifact_root();
    let scratch = crate::fixture::Scratch::new();
    let unit_out = scratch
        .path()
        .join("intermediate-build/debug/build/fake/eeeeeeeeeeeeeeee/out");
    let script = write_executable(&unit_out);
    let native = unique_test_path(&artifact_root, "split-native");
    std::fs::create_dir_all(&native).unwrap();
    let stream = stream_with_native(&native, &script);

    assert!(run_stream(stream.as_bytes()).is_ok());
    let paths = library_paths(&unit_out.join("environment"));
    assert_eq!(paths[0], native);
    assert_eq!(paths[1], artifact_root);
}

#[test]
fn binary_variables_skip_test_harnesses_and_keep_hyphens() {
    check_binary_variables();
}

fn check_binary_variables() {
    let stream = concat!(
        r#"{"reason":"compiler-artifact","package_id":"a","manifest_path":"/a/Cargo.toml","target":{"name":"a-b","kind":["bin"]},"profile":{"test":false},"executable":"/bin"}"#,
        "\n",
        r#"{"reason":"compiler-artifact","package_id":"a","manifest_path":"/a/Cargo.toml","target":{"name":"a-b","kind":["bin"]},"profile":{"test":true},"executable":"/harness"}"#,
        "\n",
        r#"{"reason":"build-finished","success":true}"#,
    );
    let built = super::parse::parse_stream(stream.as_bytes()).unwrap();
    assert_eq!(built[0].bins, [("a-b".to_owned(), Some("/bin".into()))]);
}

#[test]
fn a_reused_pid_is_not_killed() {
    check_reused_pid();
}

fn check_reused_pid() {
    let mut child = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let pid = i32::try_from(child.id()).unwrap();
    let start = super::supervise::start_of(pid).unwrap();
    super::supervise::kill_left(pid, start + 1);
    assert_eq!(child.try_wait().unwrap(), None);
    super::supervise::kill_left(pid, start);
    assert!(!child.wait().unwrap().success());
}

#[test]
fn members_of_a_recorded_group_are_recorded() {
    check_group_members();
}

fn check_group_members() {
    let mut recorded = super::supervise::Recorded::new(100);
    let first = table(&[(100, 1, 100), (200, 100, 200)]);
    super::supervise::record_roots(Some(100), &first, &mut recorded);
    let orphaned = table(&[(150, 1, 200), (300, 1, 300)]);
    super::supervise::record_roots(Some(100), &orphaned, &mut recorded);
    assert!(recorded.pids.contains_key(&150));
    assert!(!recorded.pids.contains_key(&300));
    super::supervise::record_roots(Some(100), &table(&[]), &mut recorded);
    let reused = table(&[(400, 1, 200)]);
    super::supervise::record_roots(Some(100), &reused, &mut recorded);
    assert!(!recorded.pids.contains_key(&400));
}

fn table(rows: &[(i32, i32, i32)]) -> std::collections::BTreeMap<i32, super::supervise::Proc> {
    rows.iter()
        .map(|&(pid, ppid, pgrp)| {
            let proc = super::supervise::Proc {
                ppid,
                pgrp,
                start: u64::from(pid.unsigned_abs()),
            };
            (pid, proc)
        })
        .collect()
}

#[test]
fn stat_parser_ignores_a_name_with_parens_and_non_utf8_bytes() {
    check_stat_parser();
}

fn check_stat_parser() {
    let mut stat = Vec::new();
    stat.extend_from_slice(b"4242 (fake ) S 999 888 777 ");
    stat.push(0xFF);
    stat.extend_from_slice(b" name) S 111 222 333 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 4444 0 0\n");
    let parsed = super::supervise::parse_stat(&stat).unwrap();
    assert_eq!(parsed.ppid, 111);
    assert_eq!(parsed.pgrp, 222);
    assert_eq!(parsed.start, 4444);
    assert!(super::supervise::parse_stat(b"4242 (fake) S 111 222").is_none());
}

mod supervise_identities;
