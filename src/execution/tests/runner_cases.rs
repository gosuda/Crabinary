use super::*;
use crate::lsp::{Json, parse_json};

fn install_executable(target: &Path, contents: &str) -> std::io::Result<()> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = target.with_extension(format!("tmp-{}-{seq}", std::process::id()));
    fs::write(&tmp, contents)?;
    let status = std::process::Command::new("/usr/bin/install")
        .arg("-m")
        .arg("0755")
        .arg(&tmp)
        .arg(target)
        .status();
    let _ = fs::remove_file(&tmp);
    match status? {
        status if status.success() => Ok(()),
        status => Err(std::io::Error::other(format!(
            "/usr/bin/install -m 0755 {status} for {}",
            target.display()
        ))),
    }
}

#[test]
fn selected_test_targets_keep_their_harness_and_rerun_side_effects() -> Test {
    let p = Project::new()?;
    fs::write(
        p.0.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n\
         [[test]]\nname='plain'\n[[test]]\nname='custom'\nharness=false\n[workspace]\n",
    )?;
    fs::write(
        p.0.join("src/lib.rs"),
        r#"#[test]
fn lib_writes() {
    use std::io::Write;
    std::fs::OpenOptions::new().create(true).append(true).open("lib-witness").unwrap().write_all(b"x").unwrap();
}
"#,
    )?;
    fs::create_dir_all(p.0.join("tests"))?;
    fs::write(
        p.0.join("tests/plain.rs"),
        r#"#[test]
fn plain_writes() {
    use std::io::Write;
    std::fs::OpenOptions::new().create(true).append(true).open("plain-witness").unwrap().write_all(b"p").unwrap();
}
"#,
    )?;
    fs::write(
        p.0.join("tests/custom.rs"),
        r#"fn main() {
    assert!(cfg!(test), "custom harness needs cfg(test)");
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::fs::write("custom-args", args.join("|")).unwrap();
    use std::io::Write;
    std::fs::OpenOptions::new().create(true).append(true).open("custom-witness").unwrap().write_all(b"c").unwrap();
    println!("test custom_case ... ok");
}
"#,
    )?;
    let run = |args: &[&str]| execute_cli_command(&p.request(CliCommand::Test, args));
    for count in ["p", "pp"] {
        let outcome = run(&["--test", "plain"])?;
        assert_eq!(outcome.exit_code, 0);
        assert_eq!(fs::read_to_string(p.0.join("plain-witness"))?, count);
        assert!(outcome.explanations.iter().any(|e| {
            e.stage == "test" && e.change_path.iter().any(|name| name == "plain_writes")
        }));
        assert!(!p.0.join("lib-witness").exists());
        assert!(!p.0.join("custom-witness").exists());
    }
    let custom = run(&["--test", "custom", "--", "alpha", "beta"])?;
    assert_eq!(custom.exit_code, 0);
    assert_eq!(fs::read_to_string(p.0.join("custom-args"))?, "alpha|beta");
    assert_eq!(fs::read_to_string(p.0.join("custom-witness"))?, "c");
    assert!(custom.explanations.iter().any(|e| {
        e.stage == "test-custom-partial" && e.change_path.iter().any(|name| name == "custom_case")
    }));
    assert_eq!(fs::read_to_string(p.0.join("plain-witness"))?, "pp");
    assert!(!p.0.join("lib-witness").exists());
    let custom = run(&["--test", "custom"])?;
    assert_eq!(custom.exit_code, 0);
    assert_eq!(fs::read_to_string(p.0.join("custom-args"))?, "");
    assert_eq!(fs::read_to_string(p.0.join("custom-witness"))?, "cc");
    for count in ["x", "xx"] {
        let outcome = run(&["--lib"])?;
        assert_eq!(outcome.exit_code, 0);
        assert_eq!(fs::read_to_string(p.0.join("lib-witness"))?, count);
        assert_eq!(fs::read_to_string(p.0.join("plain-witness"))?, "pp");
        assert_eq!(fs::read_to_string(p.0.join("custom-witness"))?, "cc");
        assert!(outcome.explanations.iter().any(|e| {
            e.stage == "test" && e.change_path.iter().any(|name| name == "lib_writes")
        }));
    }
    Ok(())
}

#[test]
fn completion_records_distinguish_build_only_empty_cancelled_and_failed_tests() -> Test {
    let p = Project::new()?;
    fs::write(
        p.0.join("src/lib.rs"),
        r#"#[test]
fn fails() { panic!("boom"); }
#[test]
fn cancels() {
    std::fs::write("cancel-started", b"x").unwrap();
    unsafe extern "C" { fn kill(pid: i32, sig: i32) -> i32; }
    assert_eq!(unsafe { kill(std::process::id() as i32, 2) }, 0);
    std::thread::sleep(std::time::Duration::from_secs(30));
}
"#,
    )?;
    let run = |args: &[&str]| execute_cli_command(&p.request(CliCommand::Test, args));
    let built = run(&["--lib", "--no-run"])?;
    assert_eq!(built.exit_code, 0);
    assert!(built.explanations.iter().any(|e| e.stage == "test-built"));
    assert!(!built.explanations.iter().any(|e| {
        matches!(
            e.stage.as_str(),
            "test-empty" | "test-failed" | "test-cancelled"
        )
    }));
    let empty = run(&["--lib", "--", "missing_filter"])?;
    assert_eq!(empty.exit_code, 0);
    assert!(empty.explanations.iter().any(|e| e.stage == "test-empty"));
    assert!(!p.0.join("cancel-started").exists());
    let failed = run(&["--lib", "--", "fails", "--exact"])?;
    assert_eq!(failed.exit_code, 101);
    assert!(failed.explanations.iter().any(|e| e.stage == "test-failed"));
    let cancelled = run(&["--lib", "--", "cancels", "--exact"])?;
    assert_eq!(cancelled.exit_code, 101);
    assert!(
        cancelled
            .explanations
            .iter()
            .any(|e| e.stage == "test-cancelled")
    );
    assert!(p.0.join("cancel-started").exists());
    fs::write(p.0.join("src/lib.rs"), "pub fn broken( {")?;
    let broken = run(&["--lib"])?;
    assert_eq!(broken.exit_code, 101);
    assert!(
        !broken
            .explanations
            .iter()
            .any(|e| e.stage.starts_with("test"))
    );
    Ok(())
}

#[test]
fn configured_runner_wraps_selected_tests_and_preserves_custom_harness_status() -> Test {
    let p = Project::new()?;
    let script = p.0.join("runner.sh");
    install_executable(
        &script,
        r#"#!/bin/sh
printf '%s\n' "$@" >> "$(dirname "$0")/runner.log"
shift
exec "$@"
"#,
    )?;
    fs::create_dir_all(p.0.join(".cargo"))?;
    fs::write(
        p.0.join(".cargo/config.toml"),
        format!(
            "[target.x86_64-unknown-linux-gnu]\nrunner = [\"{}\", \"wrapped\"]\n",
            script.display()
        ),
    )?;
    fs::write(
        p.0.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n\
         [[test]]\nname='custom'\nharness=false\n[workspace]\n",
    )?;
    fs::write(
        p.0.join("src/lib.rs"),
        r#"#[test]
fn lib_case() {
    use std::io::Write;
    std::fs::OpenOptions::new().create(true).append(true).open("lib-witness").unwrap().write_all(b"l").unwrap();
}
"#,
    )?;
    fs::create_dir_all(p.0.join("tests"))?;
    fs::write(
        p.0.join("tests/custom.rs"),
        r#"fn main() {
    assert!(cfg!(test), "custom harness needs cfg(test)");
    use std::io::Write;
    std::fs::OpenOptions::new().create(true).append(true).open("custom-witness").unwrap().write_all(b"c").unwrap();
    println!("test custom_case ... ok");
}
"#,
    )?;
    let outcome = execute_cli_command(&p.request(
        CliCommand::Test,
        &["--lib", "--test", "custom", "--", "--nocapture"],
    ))?;
    assert_eq!(outcome.exit_code, 0);
    assert_eq!(fs::read_to_string(p.0.join("lib-witness"))?, "l");
    assert_eq!(fs::read_to_string(p.0.join("custom-witness"))?, "c");
    assert!(
        outcome
            .explanations
            .iter()
            .any(|e| { e.stage == "test" && e.change_path.iter().any(|name| name == "lib_case") })
    );
    assert!(outcome.explanations.iter().any(|e| {
        e.stage == "test-custom-partial" && e.change_path.iter().any(|name| name == "custom_case")
    }));
    let log = fs::read_to_string(p.0.join("runner.log"))?;
    let lines: Vec<_> = log.lines().collect();
    assert_eq!(lines.len(), 6, "runner log: {log}");
    let prefix = format!("{}/target/debug/deps/", p.0.display());
    for chunk in lines.chunks(3) {
        assert_eq!(chunk[0], "wrapped");
        assert!(chunk[1].starts_with(&prefix), "runner arg: {}", chunk[1]);
        let pinned = Path::new(chunk[1]);
        assert!(matches!(
            pinned.file_name().and_then(|name| name.to_str()),
            Some("probe-crabinary-executable" | "custom-crabinary-executable")
        ));
        assert!(!pinned.try_exists()?);
        assert_eq!(chunk[2], "--nocapture");
    }
    Ok(())
}

fn wait_for_pause(marker: &Path, child: &mut std::process::Child) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        if marker.exists() {
            return true;
        }
        if matches!(child.try_wait(), Ok(Some(_))) {
            return false;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

struct RebuildObservation {
    status: i32,
    stderr: String,
}

fn wait_for_rebuild(project: &Path, child: &mut std::process::Child) -> Option<RebuildObservation> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(40);
    loop {
        if let Ok(status) = fs::read_to_string(project.join("rebuild-status.log"))
            && let Ok(status) = status.trim().parse::<i32>()
        {
            return Some(RebuildObservation {
                status,
                stderr: fs::read_to_string(project.join("rebuild.stderr")).unwrap_or_default(),
            });
        }
        if matches!(child.try_wait(), Ok(Some(_))) {
            return None;
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn newest_executable(dir: &Path, name: &str) -> Option<PathBuf> {
    fn visit(dir: &Path, name: &str, best: &mut Option<(std::time::SystemTime, PathBuf)>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.is_dir() {
                visit(&path, name, best);
            } else if metadata.is_file()
                && path.file_name().is_some_and(|file| file == name)
                && !path.components().any(|part| {
                    part.as_os_str()
                        .to_str()
                        .is_some_and(|text| text.starts_with(".crabinary-run-"))
                })
            {
                let modified = metadata.modified().unwrap_or(std::time::UNIX_EPOCH);
                if best.as_ref().is_none_or(|(time, _)| modified > *time) {
                    *best = Some((modified, path));
                }
            }
        }
    }
    let mut best = None;
    visit(dir, name, &mut best);
    best.map(|(_, path)| path)
}

fn paused_body(marker: &str) -> String {
    format!(
        r#"#[test]
fn paused_case() {{
    use std::io::Write;
    std::fs::OpenOptions::new().create(true).append(true).open("witness").unwrap().write_all(b"{marker}\n").unwrap();
}}
"#
    )
}

fn paused_project_setup(p: &Project, cli: &Path) -> Test {
    fs::write(p.0.join("src/lib.rs"), paused_body("old"))?;
    let script = p.0.join("runner.sh");
    install_executable(
        &script,
        r#"#!/bin/sh
cli=$1
shift
printf '%s\n' "$(basename "$1")" > runner-basename.log
dir=$(dirname "$1")
ls -A "$dir" > runner-siblings.log
test -x "$1" || exit 92
printf 'ready\n' > paused
n=0
while [ ! -e rebuild ] && [ ! -e release ] && [ "$n" -lt 600 ]; do sleep 0.05; n=$((n+1)); done
if [ -e rebuild ]; then
/usr/bin/timeout --kill-after=2s 30s "$cli" test --lib --no-run --locked --target-dir=target -j2 >rebuild.stdout 2>rebuild.stderr
printf '%s\n' "$?" >rebuild-status.tmp
mv rebuild-status.tmp rebuild-status.log
fi
n=0
while [ ! -e release ] && [ "$n" -lt 1400 ]; do sleep 0.05; n=$((n+1)); done
missing=0
for entry in "$dir"/*; do [ -e "$entry" ] || missing=$((missing+1)); done
printf '%s\n' "$missing" > siblings-missing.log
if [ -e "$dir/late.bin" ]; then printf 'present\n' > late-visible.log; else printf 'absent\n' > late-visible.log; fi
exec "$@"
"#,
    )?;
    fs::create_dir_all(p.0.join(".cargo"))?;
    fs::write(
        p.0.join(".cargo/config.toml"),
        format!(
            "[target.x86_64-unknown-linux-gnu]\nrunner = [\"{}\", \"{}\"]\n",
            script.display(),
            cli.display()
        ),
    )?;
    Ok(())
}

fn timeout_cli(
    project: &Path,
    cli: &Path,
    adapter: &Path,
    store: &Path,
    limit: &str,
    args: &[&str],
) -> std::process::Command {
    let mut command = fixture_command(Path::new("/usr/bin/timeout"), project);
    command
        .args(["--kill-after=2s", limit])
        .arg(cli)
        .args(args)
        .env("CRABINARY_BIN", cli)
        .env("CRABINARY_ADAPTER_BIN", adapter)
        .env("CRABINARY_STORE_DIR", store)
        .env_remove("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER");
    command
}

fn assert_paused_run(
    p: &Project,
    report: &Path,
    paused: bool,
    first: &std::process::Output,
    second: Option<&RebuildObservation>,
    direct: Option<&std::process::Output>,
) -> Test {
    assert!(
        paused,
        "wrapper did not pause before exec: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    let second = second.ok_or("second build did not run")?;
    assert!(
        second.status == 0,
        "rebuild (status {}): {}",
        second.status,
        second.stderr
    );
    let direct = direct.ok_or("direct harness not found after rebuild")?;
    assert!(
        direct.status.success(),
        "direct: {}",
        String::from_utf8_lossy(&direct.stderr)
    );
    assert_eq!(
        first.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&first.stdout),
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(fs::read_to_string(p.0.join("witness"))?, "new\nold\n");
    assert_eq!(
        fs::read_to_string(p.0.join("runner-basename.log"))?.trim(),
        "probe-crabinary-executable"
    );
    let siblings = fs::read_to_string(p.0.join("runner-siblings.log"))?;
    assert!(
        siblings
            .lines()
            .any(|line| line == "probe-crabinary-executable")
            && siblings.lines().count() > 1
            && !siblings.lines().any(|line| line == "late.bin"),
        "launch siblings: {siblings}"
    );
    assert_eq!(
        fs::read_to_string(p.0.join("siblings-missing.log"))?.trim(),
        "0"
    );
    assert_eq!(
        fs::read_to_string(p.0.join("late-visible.log"))?.trim(),
        "absent"
    );
    let records = fs::read_to_string(report)?
        .lines()
        .map(parse_json)
        .collect::<Result<Vec<_>, _>>()?;
    assert!(records.iter().any(|record| {
        record.get("stage").and_then(Json::as_str) == Some("test")
            && record
                .get("change_path")
                .and_then(Json::as_array)
                .is_some_and(|path| {
                    path.iter()
                        .any(|entry| entry.as_str() == Some("paused_case"))
                        && path.last().and_then(Json::as_str) == Some("exit_code=0")
                })
    }));
    Ok(())
}

#[test]
fn paused_wrapper_executes_original_harness_after_rebuild() -> Test {
    use std::process::Stdio;
    let _shared_queue = super::scheduler_cases::shared_queue_guard();
    let p = Project::new()?;
    let scratch = Scratch::new()?;
    let cli = cli_binary()?;
    let adapter = adapter_binary()?;
    paused_project_setup(&p, &cli)?;
    let store = scratch.0.join("store");
    let report_path = p.0.join("execution.jsonl");
    let report = report_path.to_str().ok_or("non-UTF-8 report path")?;
    let mut first = timeout_cli(
        &p.0,
        &cli,
        &adapter,
        &store,
        "90s",
        &[
            "test",
            "--lib",
            "--locked",
            "--target-dir=target",
            "-j2",
            "--explain-file",
            report,
        ],
    )
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()?;
    let paused = wait_for_pause(&p.0.join("paused"), &mut first);
    let second = if paused {
        fs::write(p.0.join("src/lib.rs"), paused_body("new"))?;
        fs::write(p.0.join("rebuild"), b"")?;
        wait_for_rebuild(&p.0, &mut first)
    } else {
        None
    };
    let direct = if paused && second.as_ref().is_some_and(|rebuild| rebuild.status == 0) {
        newest_executable(&p.0.join("target"), "probe-crabinary-executable")
    } else {
        None
    };
    if let Some(path) = &direct
        && let Some(parent) = path.parent()
    {
        fs::write(parent.join("late.bin"), b"late")?;
    }
    let direct_output = match &direct {
        Some(path) => Some(
            fixture_command(Path::new("/usr/bin/timeout"), &p.0)
                .args(["--kill-after=2s", "10s"])
                .arg(path)
                .output()?,
        ),
        None => None,
    };
    fs::write(p.0.join("release"), b"")?;
    let first_output = first.wait_with_output()?;
    assert_paused_run(
        &p,
        &report_path,
        paused,
        &first_output,
        second.as_ref(),
        direct_output.as_ref(),
    )?;
    Ok(())
}

#[test]
fn wrapper_banner_before_zero_tests_records_test_empty() -> Test {
    let p = Project::new()?;
    let script = p.0.join("runner.sh");
    install_executable(
        &script,
        "#!/bin/sh\nprintf '%s\\n' \"running under emulator\"\nexec \"$@\"\n",
    )?;
    fs::create_dir_all(p.0.join(".cargo"))?;
    fs::write(
        p.0.join(".cargo/config.toml"),
        format!(
            "[target.x86_64-unknown-linux-gnu]\nrunner = [\"{}\"]\n",
            script.display()
        ),
    )?;
    fs::write(p.0.join("src/lib.rs"), "#[test] fn present_case() {}\n")?;
    let outcome =
        execute_cli_command(&p.request(CliCommand::Test, &["--lib", "--", "missing_filter"]))?;
    assert_eq!(outcome.exit_code, 0);
    let stages: Vec<_> = outcome
        .explanations
        .iter()
        .map(|record| record.stage.as_str())
        .collect();
    assert!(
        outcome
            .explanations
            .iter()
            .any(|record| record.stage == "test-empty"),
        "stages: {stages:?}"
    );
    assert!(
        !outcome
            .explanations
            .iter()
            .any(|record| record.stage == "test"),
        "stages: {stages:?}"
    );
    Ok(())
}

#[test]
fn cfg_runner_respects_overrides_and_rejects_ambiguous_matches() -> Test {
    let p = Project::new()?;
    fs::write(p.0.join("src/lib.rs"), "#[test] fn selected() {}\n")?;
    fs::write(
        p.0.join("wrapper.sh"),
        "printf '%s\\n' \"$1\" >> calls\nexit \"$2\"\n",
    )?;
    fs::create_dir_all(p.0.join(".cargo"))?;
    fs::create_dir_all(p.0.join("member/.cargo"))?;
    let parent = p.0.join(".cargo/config.toml");
    let local = p.0.join("member/.cargo/config.toml");
    let unix = "[target.'cfg(unix)']\nrunner=['/bin/sh','wrapper.sh','unix','17']\n";
    let linux = "[target.'cfg(target_os = \"linux\")']\nrunner='/bin/sh wrapper.sh linux 18'\n";
    let exact = "[target.x86_64-unknown-linux-gnu]\nrunner='/bin/sh wrapper.sh exact 19'\n";
    fs::write(&parent, unix.replace("17", "15"))?;
    fs::write(
        &local,
        format!("{unix}[target.'cfg(windows)']\nrunner='/bin/false'\n"),
    )?;
    let mut request = p.request(CliCommand::Test, &["--lib", "--target-dir=../target"]);
    request.workspace_root = p.0.join("member");
    let check_exit = |expected: &str| -> Test {
        let outcome = execute_cli_command(&request)?;
        assert_eq!(outcome.exit_code, 101);
        assert!(outcome.explanations.iter().any(|record| {
            record.stage == "test-failed"
                && record
                    .change_path
                    .last()
                    .is_some_and(|item| item == expected)
        }));
        Ok(())
    };
    check_exit("exit_code=17")?;
    fs::write(&local, format!("{unix}{linux}"))?;
    std::assert_matches!(
        execute_cli_command(&request),
        Err(CrabinaryError::InvalidInput { .. })
    );
    fs::write(&parent, exact)?;
    check_exit("exit_code=19")?;
    assert_eq!(fs::read_to_string(p.0.join("calls"))?, "unix\nexact\n");
    Ok(())
}

#[test]
fn runner_executes_selected_binary_after_public_path_replacement() -> Test {
    let p = Project::new()?;
    fs::create_dir_all(p.0.join("target/debug"))?;
    fs::write(p.0.join("target/debug/probe.json"), "selected resources")?;
    fs::write(
        p.0.join("src/main.rs"),
        r#"fn main() {
    let arg = std::env::args_os().next().unwrap();
    let path = std::path::Path::new(&arg);
    if path.file_name().unwrap() != "probe" {
        std::process::exit(44);
    }
    assert_eq!(std::fs::read_to_string(path.with_extension("json")).unwrap(), "selected resources");
    println!("selected");
    std::process::exit(23);
}"#,
    )?;
    install_executable(
        &p.0.join("replacement"),
        "#!/bin/sh\necho replaced\nexit 42\n",
    )?;
    fs::write(
        p.0.join("wrapper.sh"),
        "set -e\ntest \"$1\" -ef target/debug/probe\nmv replacement target/debug/probe\nexec \"$@\"\n",
    )?;
    let output = run_cli_env(
        &p.0,
        &["run", "--target-dir=target", "-j1"],
        &[(
            "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER",
            "/bin/sh wrapper.sh",
        )],
    )?;
    assert_eq!(output.status.code(), Some(23), "{output:?}");
    assert_eq!(output.stdout, b"selected\n");
    let replaced = std::process::Command::new(p.0.join("target/debug/probe")).output()?;
    assert_eq!(replaced.status.code(), Some(42));
    assert_eq!(replaced.stdout, b"replaced\n");
    Ok(())
}

#[test]
fn custom_harness_streams_raw_output_before_reading_acknowledgement() -> Test {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;

    let p = Project::new()?;
    let scratch = Scratch::new()?;
    let cli = cli_binary()?;
    let report = p.0.join("execution.jsonl");
    fs::write(
        p.0.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n\
         [[test]]\nname='dialog'\nharness=false\n[workspace]\n",
    )?;
    fs::create_dir(p.0.join("tests"))?;
    fs::write(
        p.0.join("tests/dialog.rs"),
        r#"use std::io::{Read, Write};
fn main() {
    std::io::stdout().write_all(b"READY\xff").unwrap();
    std::io::stdout().flush().unwrap();
    std::io::stderr().write_all(b"ERR\xfe").unwrap();
    std::io::stderr().flush().unwrap();
    let mut ack = [0; 3];
    std::io::stdin().read_exact(&mut ack).unwrap();
    assert_eq!(&ack, b"ACK");
    print!("\ntest handshake ... ok");
}"#,
    )?;
    let mut child = fixture_command(Path::new("/usr/bin/timeout"), &p.0)
        .args(["--kill-after=2s", "30s"])
        .arg(&cli)
        .args([
            "test",
            "--test",
            "dialog",
            "--message-format=json",
            "--explain-file",
        ])
        .arg(&report)
        .env("CRABINARY_BIN", &cli)
        .env("CRABINARY_ADAPTER_BIN", adapter_binary()?)
        .env("CRABINARY_STORE_DIR", scratch.0.join("store"))
        .env_remove("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdout = BufReader::new(child.stdout.take().ok_or("missing stdout")?);
    let mut stderr = BufReader::new(child.stderr.take().ok_or("missing stderr")?);
    let mut line = String::new();
    loop {
        line.clear();
        assert_ne!(stdout.read_line(&mut line)?, 0, "missing build completion");
        let event = parse_json(line.trim_end())?;
        if event.get("reason").and_then(Json::as_str) == Some("build-finished") {
            assert_eq!(event.get("success").and_then(Json::as_bool), Some(true));
            break;
        }
    }
    let mut ready = [0; 6];
    stdout.read_exact(&mut ready)?;
    assert_eq!(&ready, b"READY\xff");
    let mut error = Vec::new();
    stderr.read_until(0xfe, &mut error)?;
    assert!(error.ends_with(b"ERR\xfe"));
    child
        .stdin
        .take()
        .ok_or("missing stdin")?
        .write_all(b"ACK")?;
    let mut tail = Vec::new();
    stdout.read_to_end(&mut tail)?;
    assert_eq!(tail, b"\ntest handshake ... ok");
    assert_eq!(child.wait()?.code(), Some(0));
    let records = fs::read_to_string(report)?
        .lines()
        .map(parse_json)
        .collect::<Result<Vec<_>, _>>()?;
    assert!(records.iter().any(|record| {
        record.get("stage").and_then(Json::as_str) == Some("test-custom-partial")
            && record
                .get("change_path")
                .and_then(Json::as_array)
                .is_some_and(|path| {
                    path.iter().any(|entry| entry.as_str() == Some("handshake"))
                        && path.last().and_then(Json::as_str) == Some("exit_code=0")
                })
    }));
    Ok(())
}

fn inherited_pipe_exit(mode: &str, stage: &str, expected: &str) -> Test {
    let p = Project::new()?;
    let scratch = Scratch::new()?;
    let cli = cli_binary()?;
    fs::write(
        p.0.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[[test]]\nname='orphan'\nharness=false\n[workspace]\n",
    )?;
    fs::create_dir(p.0.join("tests"))?;
    fs::write(p.0.join("src/lib.rs"), "pub fn f() {}")?;
    fs::write(
        p.0.join("tests/orphan.rs"),
        r#"use std::{io::Write, process::{Command, Stdio}};
fn main() {
    let mode = std::env::args().nth(1).unwrap();
    if mode == "helper" {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(45);
        while !std::path::Path::new("release").exists() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        std::fs::write("witness", b"released").unwrap();
        return;
    }
    let _child = Command::new(std::env::current_exe().unwrap()).arg("helper")
        .stdin(Stdio::null()).stdout(Stdio::inherit()).stderr(Stdio::null()).spawn().unwrap();
    print!("test orphan_case ... ok\ntest orphan_tail ... ok\n");
    std::io::stdout().flush().unwrap();
    if mode == "signal" {
        use std::os::unix::process::CommandExt;
        panic!("{}", Command::new("/bin/sh").args(["-c","kill -TERM $$"]).exec());
    }
    std::process::exit(7);
}"#,
    )?;
    let report = p.0.join("execution.jsonl");
    let output = fixture_command(Path::new("/usr/bin/timeout"), &p.0)
        .args(["--kill-after=2s", "30s"])
        .arg(&cli)
        .args([
            "test",
            "--test",
            "orphan",
            "-j1",
            "--message-format=json",
            "--explain-file",
        ])
        .arg(&report)
        .args(["--", mode])
        .env("CRABINARY_BIN", &cli)
        .env("CRABINARY_ADAPTER_BIN", adapter_binary()?)
        .env("CRABINARY_STORE_DIR", scratch.0.join("store"))
        .env_remove("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER")
        .output()?;
    fs::write(p.0.join("release"), "")?;
    assert_eq!(output.status.code(), Some(101), "{output:?}");
    let witness = p.0.join("witness");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !witness.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(fs::read(witness)?, b"released");
    assert!(String::from_utf8_lossy(&output.stdout).contains("test orphan_tail ... ok"));
    let records = fs::read_to_string(&report)?;
    let execution = records
        .lines()
        .map(parse_json)
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .find(|row| row.get("stage").and_then(Json::as_str) == Some(stage))
        .ok_or("missing harness execution record")?;
    let path = execution
        .get("change_path")
        .and_then(Json::as_array)
        .ok_or("missing child evidence")?;
    assert!(path.iter().any(|name| name.as_str() == Some("orphan_case")));
    assert!(path.iter().any(|name| name.as_str() == Some("orphan_tail")));
    assert_eq!(path.last().and_then(Json::as_str), Some(expected));
    Ok(())
}

#[test]
fn runner_reports_exit_while_descendant_holds_stdout() -> Test {
    inherited_pipe_exit("exit", "test-failed", "exit_code=7")
}

#[test]
fn runner_reports_signal_while_descendant_holds_stdout() -> Test {
    inherited_pipe_exit("signal", "test-cancelled", "signal=15")
}

fn filled_pipe() -> std::io::Result<(std::io::PipeReader, std::fs::File, usize)> {
    use std::{io::Write, os::fd::AsFd};
    let (reader, mut writer) = std::io::pipe()?;
    let flags = rustix::fs::fcntl_getfl(writer.as_fd()).map_err(std::io::Error::from)?;
    rustix::fs::fcntl_setfl(writer.as_fd(), flags | rustix::fs::OFlags::NONBLOCK)
        .map_err(std::io::Error::from)?;
    let chunk = [b'f'; 8_192];
    let mut written = 0_usize;
    loop {
        match writer.write(&chunk) {
            Ok(0) => {
                return Err(std::io::Error::other("pipe prefill made no progress"));
            }
            Ok(count) => written += count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(error) => return Err(error),
        }
    }
    rustix::fs::fcntl_setfl(writer.as_fd(), flags & !rustix::fs::OFlags::NONBLOCK)
        .map_err(std::io::Error::from)?;
    let write_end = writer.as_fd().try_clone_to_owned()?;
    Ok((reader, std::fs::File::from(write_end), written))
}

fn harness_identity(pid_path: &Path) -> Option<(u32, u64)> {
    let contents = fs::read_to_string(pid_path).ok()?;
    let mut fields = contents.split_whitespace();
    let pid = fields.next()?.parse().ok()?;
    let starttime = fields.next()?.parse().ok()?;
    Some((pid, starttime))
}

fn harness_exited(identity: (u32, u64)) -> bool {
    let (pid, starttime) = identity;
    match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(contents) => {
            let Some((_, tail)) = contents.rsplit_once(')') else {
                return false;
            };
            let mut fields = tail.split_whitespace();
            let state = fields.next();
            let observed = fields.nth(18).and_then(|field| field.parse::<u64>().ok());
            state == Some("Z") && observed == Some(starttime)
        }
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

fn wait_for_harness_exit(pid_path: &Path) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        if let Some(identity) = harness_identity(pid_path)
            && harness_exited(identity)
        {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn wait_for_witness(path: &Path) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        if path.exists() {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn finish_child(child: &mut Option<std::process::Child>) -> Option<i32> {
    let mut child = child.take()?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.code(),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Ok(None) | Err(_) => break,
        }
    }
    let _ = child.kill();
    let reap_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.code(),
            Ok(None) if std::time::Instant::now() < reap_deadline => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Ok(None) | Err(_) => return None,
        }
    }
}

fn stalled_project_setup(p: &Project) -> Test {
    fs::write(
        p.0.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n\
         [[test]]\nname='stalled'\nharness=false\n[workspace]\n",
    )?;
    fs::write(
        p.0.join("src/lib.rs"),
        r#"#[test]
fn second_case() {
    std::fs::write("second-witness", b"entered\n").unwrap();
}
"#,
    )?;
    fs::create_dir(p.0.join("tests"))?;
    fs::write(
        p.0.join("tests/stalled.rs"),
        r#"fn main() {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
    let tail = stat.rsplit_once(')').unwrap().1;
    let starttime = tail.split_whitespace().nth(19).unwrap();
    std::fs::write(
        "harness.pid",
        format!("{} {starttime}\n", std::process::id()),
    )
    .unwrap();
    use std::io::Write;
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(b"stalled-line\n").unwrap();
    stdout.flush().unwrap();
}
"#,
    )?;
    Ok(())
}

#[test]
fn stalled_stdout_releases_single_slot_at_harness_exit() -> Test {
    use std::{io::Read, process::Stdio};
    let _shared_queue = super::scheduler_cases::shared_queue_guard();
    let p = Project::new()?;
    let scratch = Scratch::new()?;
    let cli = cli_binary()?;
    let adapter = adapter_binary()?;
    let store = scratch.0.join("store");
    stalled_project_setup(&p)?;
    let (first_reader, first_writer, filler_count) = filled_pipe()?;
    let mut first = Some(
        timeout_cli(
            &p.0,
            &cli,
            &adapter,
            &store,
            "90s",
            &[
                "test",
                "--test",
                "stalled",
                "--locked",
                "--target-dir=target",
                "-j1",
            ],
        )
        .stdin(Stdio::null())
        .stdout(Stdio::from(first_writer))
        .stderr(Stdio::piped())
        .spawn()?,
    );
    let mut first_stdout = Some(first_reader);
    let exited = wait_for_harness_exit(&p.0.join("harness.pid"));
    let mut second = None;
    let mut second_stdout = None;
    if exited
        && let Ok(mut child) = timeout_cli(
            &p.0,
            &cli,
            &adapter,
            &store,
            "30s",
            &["test", "--lib", "--locked", "--target-dir=target", "-j1"],
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        second_stdout = child.stdout.take();
        second = Some(child);
    }
    let entered = second.is_some() && wait_for_witness(&p.0.join("second-witness"));
    let mut first_drained = Vec::new();
    let mut second_drained = Vec::new();
    if entered {
        if let Some(stdout) = &mut first_stdout {
            let _ = stdout.read_to_end(&mut first_drained);
        }
        if let Some(stdout) = &mut second_stdout {
            let _ = stdout.read_to_end(&mut second_drained);
        }
    }
    drop(first_stdout.take());
    drop(second_stdout.take());
    let first_status = finish_child(&mut first);
    let second_status = finish_child(&mut second);
    assert!(filler_count > 0, "pipe prefill wrote no filler");
    assert!(exited, "harness never exited while stdout unread");
    assert!(entered, "second unit never entered before drain");
    assert_eq!(first_status, Some(0));
    assert_eq!(second_status, Some(0));
    let mut expected = vec![b'f'; filler_count];
    expected.extend_from_slice(b"stalled-line\n");
    assert_eq!(first_drained, expected);
    assert_eq!(fs::read(p.0.join("second-witness"))?, b"entered\n");
    Ok(())
}

#[test]
fn runner_environment_configuration_wraps_selected_tests() -> Test {
    let p = Project::new()?;
    let script = p.0.join("runner.sh");
    install_executable(
        &script,
        r#"#!/bin/sh
printf '%s\n' "$@" >> "$(dirname "$0")/runner.log"
shift
exec "$@"
"#,
    )?;
    fs::create_dir_all(p.0.join(".cargo"))?;
    fs::write(
        p.0.join(".cargo/config.toml"),
        format!(
            "[env]\nCARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER = \"{} tagged\"\n",
            script.display()
        ),
    )?;
    fs::write(
        p.0.join("src/lib.rs"),
        r#"#[test]
fn env_case() {
    use std::io::Write;
    std::fs::OpenOptions::new().create(true).append(true).open("env-witness").unwrap().write_all(b"e").unwrap();
}
"#,
    )?;
    let outcome = execute_cli_command(&p.request(CliCommand::Test, &["--lib"]))?;
    assert_eq!(outcome.exit_code, 0);
    assert_eq!(fs::read_to_string(p.0.join("env-witness"))?, "e");
    assert!(
        outcome
            .explanations
            .iter()
            .any(|e| { e.stage == "test" && e.change_path.iter().any(|name| name == "env_case") })
    );
    let log = fs::read_to_string(p.0.join("runner.log"))?;
    let lines: Vec<_> = log.lines().collect();
    assert_eq!(lines.len(), 2, "runner log: {log}");
    assert_eq!(lines[0], "tagged");
    assert!(lines[1].starts_with(&format!("{}/target/debug/deps/", p.0.display())));
    Ok(())
}

#[test]
fn run_program_uses_invocation_directory_as_working_directory() -> Test {
    let p = Project::new()?;
    fs::create_dir_all(p.0.join("member"))?;
    fs::write(
        p.0.join("src/main.rs"),
        r#"fn main() { let _ = std::fs::write("witness", "w"); }"#,
    )?;
    let mut request = p.request(CliCommand::Run, &["--locked", "--target-dir=../target"]);
    request.workspace_root = p.0.join("member");
    let outcome = execute_cli_command(&request)?;
    assert_eq!(outcome.exit_code, 0);
    assert_eq!(fs::read_to_string(p.0.join("member/witness"))?, "w");
    assert!(!p.0.join("witness").exists());
    Ok(())
}

fn run_cli_env(
    project: &Path,
    args: &[&str],
    env: &[(&str, &str)],
) -> Result<std::process::Output, Box<dyn std::error::Error>> {
    let cli = cli_binary()?;
    let adapter = adapter_binary()?;
    let scratch = Scratch::new()?;
    Ok(fixture_command(&cli, project)
        .env("CRABINARY_BIN", &cli)
        .env("CRABINARY_ADAPTER_BIN", &adapter)
        .env("CRABINARY_STORE_DIR", scratch.0.join("store"))
        .envs(env.iter().copied())
        .args(args)
        .output()?)
}

fn last_json(stdout: &[u8]) -> Result<Json, Box<dyn std::error::Error>> {
    let text = String::from_utf8_lossy(stdout);
    let line = text.lines().last().ok_or("empty json stream")?;
    parse_json(line)
        .map_err(|e| Box::new(std::io::Error::other(e.clone())) as Box<dyn std::error::Error>)
}

#[test]
fn env_only_rerun_directive_ignores_unrelated_package_files() -> Test {
    let p = Project::new()?;
    fs::write(
        p.0.join("build.rs"),
        r#"fn main() {
    use std::io::Write;
    std::fs::OpenOptions::new().create(true).append(true).open("bs-witness").unwrap().write_all(b"x").unwrap();
    println!("cargo:rerun-if-env-changed=CRABINARY_UNUSED_PROBE");
}
"#,
    )?;
    fs::write(p.0.join("src/lib.rs"), "#[test]\nfn unit() {}\n")?;
    let outcome = execute_cli_command(&p.request(CliCommand::Test, &["--lib"]))?;
    assert_eq!(outcome.exit_code, 0);
    assert_eq!(fs::read_to_string(p.0.join("bs-witness"))?, "x");
    fs::write(p.0.join("unrelated.txt"), "unrelated")?;
    let outcome = execute_cli_command(&p.request(CliCommand::Test, &["--lib"]))?;
    assert_eq!(outcome.exit_code, 0);
    assert_eq!(fs::read_to_string(p.0.join("bs-witness"))?, "x");
    Ok(())
}

#[test]
fn single_slot_run_can_check_its_own_workspace() -> Test {
    nested_check(&[])
}

fn nested_check(wrappers: &[(&str, &str)]) -> Test {
    let p = Project::new()?;
    if !wrappers.is_empty() {
        fs::create_dir_all(p.0.join(".cargo"))?;
        fs::write(
            p.0.join(".cargo/config.toml"),
            "[target.'cfg(unix)']\nrunner=['/bin/sh','wrapper.sh']\n",
        )?;
        for (file, script) in wrappers {
            fs::write(p.0.join(file), script)?;
        }
    }
    fs::write(
        p.0.join("src/main.rs"),
        r#"fn main() {
    assert!(std::env::var_os("CRABINARY_OBSERVE_FILE").is_none());
    std::fs::write("src/lib.rs", "pub fn freshly_checked() {}").unwrap();
    let status = std::process::Command::new(std::env::var_os("CRABINARY_BIN").unwrap())
        .args(["check", "--lib", "--locked", "--target-dir=target", "-j1"])
        .status().unwrap();
    assert!(status.success());
}"#,
    )?;
    let cli = cli_binary()?;
    let scratch = Scratch::new()?;
    let output = fixture_command(Path::new("/usr/bin/timeout"), &p.0)
        .args(["--kill-after=2s", "30s"])
        .arg(&cli)
        .args(["run", "--locked", "--target-dir=target", "-j1"])
        .env("CRABINARY_BIN", &cli)
        .env("CRABINARY_ADAPTER_BIN", adapter_binary()?)
        .env("CRABINARY_STORE_DIR", scratch.0.join("store"))
        .env("CRABINARY_OBSERVE_FILE", p.0.join("private"))
        .output()?;
    assert!(
        output.status.success(),
        "{}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(fs::metadata(p.0.join("target/debug/libprobe.rmeta"))?.len() > 0);
    Ok(())
}

#[test]
fn non_exec_cfg_runner_preserves_single_slot_check() -> Test {
    nested_check(&[("wrapper.sh", "\"$@\"; rc=$?; exit \"$rc\"\n")])
}

#[test]
fn two_non_exec_wrappers_preserve_single_slot_check() -> Test {
    nested_check(&[
        (
            "wrapper.sh",
            "/bin/sh inner.sh \"$@\"; rc=$?; exit \"$rc\"\n",
        ),
        ("inner.sh", "\"$@\"; rc=$?; exit \"$rc\"\n"),
    ])
}

#[test]
fn wrapped_run_finds_adjacent_file_next_to_program() -> Test {
    let p = Project::new()?;
    fs::create_dir_all(p.0.join("target/debug"))?;
    fs::write(p.0.join("target/debug/data.bin"), "adjacent\n")?;
    fs::write(
        p.0.join("src/main.rs"),
        r#"fn main() {
    let argv0 = std::env::args().next().expect("missing argv0");
    let sibling = std::path::Path::new(&argv0).with_file_name("data.bin");
    let contents = std::fs::read_to_string(&sibling)
        .unwrap_or_else(|error| panic!("{}: {error}", sibling.display()));
    assert_eq!(contents, "adjacent\n");
    let new_file = std::env::args_os().nth(1).unwrap();
    assert_eq!(std::fs::read_to_string(new_file).unwrap(), "from wrapper");
}"#,
    )?;
    fs::write(
        p.0.join("wrapper.sh"),
        "printf 'from wrapper' > target/debug/late.bin\nexec \"$@\" target/debug/late.bin\n",
    )?;
    let output = run_cli_env(
        &p.0,
        &["run", "--target-dir=target", "-j1"],
        &[(
            "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER",
            "/bin/sh wrapper.sh",
        )],
    )?;
    assert!(
        output.status.success(),
        "{}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read_to_string(p.0.join("target/debug/data.bin"))?,
        "adjacent\n"
    );
    Ok(())
}

#[test]
fn run_and_test_children_observe_a_locked_parent_permit() -> Test {
    let p = Project::new()?;
    fs::write(p.0.join("src/main.rs"), "fn main() {}\n")?;
    fs::write(
        p.0.join("src/lib.rs"),
        "#[test] fn runs() {}\n/// ```\n/// assert_eq!(2 + 2, 4);\n/// ```\npub const SAMPLE: u8 = 4;\n",
    )?;
    let runner = p.0.join("runner");
    install_executable(
        &runner,
        r#"#!/bin/sh
for fd in /proc/$PPID/fd/*; do
    ticket=$(readlink "$fd") || continue
    case "$ticket" in
        "$POOL"/hold-*)
            flock -n -E 79 "$ticket" true
            [ "$?" = 79 ] || exit 80
            if [ "$1" = --test ]; then
                rustdoc "$@" || exit $?
            else
                "$@" || exit $?
            fi
            flock -n -E 79 "$ticket" true
            [ "$?" = 79 ] || exit 82
            printf 'locked\n' >> admitted
            exit 0
            ;;
    esac
done
exit 81
"#,
    )?;
    let pool = permit::default_dir();
    let runner = runner.to_str().ok_or("non-UTF-8 runner")?;
    let env = [
        ("POOL", pool.to_str().ok_or("non-UTF-8 pool")?),
        ("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER", runner),
        ("RUSTDOC", runner),
    ];
    for args in [
        &["run", "-j1"][..],
        &["test", "--lib", "-j1"],
        &["test", "--doc", "-j1"],
    ] {
        let output = run_cli_env(&p.0, args, &env)?;
        assert!(
            output.status.success(),
            "{args:?}: {} ({})",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }
    assert_eq!(
        fs::read_to_string(p.0.join("admitted"))?,
        "locked\nlocked\nlocked\n"
    );
    Ok(())
}

#[test]
fn configured_rustflags_apply_to_library_but_not_doctests() -> Test {
    let p = Project::new()?;
    fs::OpenOptions::new()
        .append(true)
        .open(p.0.join("Cargo.toml"))?
        .write_all(b"[lints.rust]\nunexpected_cfgs={level='deny',check-cfg=['cfg(probe)']}\n")?;
    fs::write(
        p.0.join("src/lib.rs"),
        r#"/// ```
/// assert!(probe::COMPILED_WITH_PROBE);
/// assert!(!cfg!(probe));
/// assert!(std::fs::write("doc-witness", "ran").is_ok());
/// ```
pub const COMPILED_WITH_PROBE: bool = cfg!(probe);
"#,
    )?;
    fs::create_dir_all(p.0.join(".cargo"))?;
    for config in [
        "[build]\nrustflags=['--cfg=probe']\n",
        "[target.x86_64-unknown-linux-gnu]\nrustflags=['--cfg','probe']\n",
    ] {
        fs::write(p.0.join(".cargo/config.toml"), config)?;
        let output = run_cli_env(&p.0, &["test", "--doc"], &[])?;
        assert!(
            output.status.success(),
            "{config}: {} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(fs::read_to_string(p.0.join("doc-witness"))?, "ran");
        fs::remove_file(p.0.join("doc-witness"))?;
    }
    Ok(())
}

#[test]
fn doctests_receive_rustdocflags_not_rustflags() -> Test {
    let p = Project::new()?;
    fs::write(
        p.0.join("src/lib.rs"),
        r#"/// ```
/// #[cfg(doc_probe)]
/// compile_error!("rustdoc flag");
/// ```
pub fn f() {}
"#,
    )?;
    let rustflags = run_cli_env(
        &p.0,
        &["test", "--doc"],
        &[("RUSTFLAGS", "--cfg doc_probe")],
    )?;
    assert!(
        rustflags.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&rustflags.stderr)
    );
    let rustdocflags = run_cli_env(
        &p.0,
        &["test", "--doc"],
        &[("RUSTDOCFLAGS", "--cfg doc_probe")],
    )?;
    assert_eq!(rustdocflags.status.code(), Some(101));
    Ok(())
}

#[test]
fn building_two_binaries_shares_one_reclamation_budget() -> Test {
    let p = Project::new()?;
    let scratch = Scratch::new()?;
    let store = GenerationStore::open(scratch.0.join("store"))?;
    fs::create_dir_all(p.0.join("src/bin"))?;
    for name in ["first", "second"] {
        fs::write(p.0.join(format!("src/bin/{name}.rs")), "fn main() {}")?;
    }
    let shard = store.root().join("blobs/00");
    fs::create_dir_all(&shard)?;
    let orphans: Vec<_> = (0..96).map(|i| shard.join(format!("{i:062x}"))).collect();
    for path in &orphans {
        fs::write(path, b"orphan")?;
    }
    for _ in 0..8 {
        let build = run_fixture_cli(&p.0, store.root(), &["build", "--bins"])?;
        assert!(
            build.status.success(),
            "{}",
            String::from_utf8_lossy(&build.stderr)
        );
        assert!(p.0.join("target/debug/first").is_file());
        assert!(p.0.join("target/debug/second").is_file());
        let removed = orphans.iter().filter(|path| !path.exists()).count();
        assert!(removed <= 32, "one request reclaimed {removed} orphans");
        if removed > 0 {
            return Ok(());
        }
    }
    Err("completed builds made no progress reclaiming orphan blobs".into())
}

#[test]
fn linker_bookkeeping_names_remain_runnable_after_build_and_reuse() -> Test {
    let p = Project::new()?;
    let scratch = Scratch::new()?;
    let store = scratch.0.join("store");
    fs::create_dir_all(p.0.join("src/bin"))?;
    for (name, code) in [("linked", 29), ("link", 31), ("linker", 37), ("cc", 41)] {
        fs::write(
            p.0.join(format!("src/bin/{name}.rs")),
            format!("fn main() {{ std::process::exit({code}); }}"),
        )?;
        for _ in 0..2 {
            let build = run_fixture_cli(&p.0, &store, &["build", "--bin", name])?;
            assert!(
                build.status.success(),
                "{name}: {}",
                String::from_utf8_lossy(&build.stderr)
            );
            let exe = p.0.join("target/debug").join(name);
            assert_eq!(std::process::Command::new(exe).status()?.code(), Some(code));
        }
    }
    Ok(())
}

fn assert_object_hit(explain: &Path) -> Test {
    let records = fs::read_to_string(explain)?;
    assert!(
        records.lines().any(|line| {
            parse_json(line).is_ok_and(|record| {
                record.get("stage").and_then(Json::as_str) == Some("object")
                    && record.get("decision").and_then(Json::as_str) == Some("CacheHit")
            })
        }),
        "{records}"
    );
    Ok(())
}

#[test]
fn cached_link_uses_restored_objects_after_target_move() -> Test {
    let p = Project::new()?;
    let scratch = Scratch::new()?;
    let store = scratch.0.join("store");
    fs::write(
        p.0.join("src/main.rs"),
        "fn main() { std::process::exit(43); }",
    )?;
    let original = scratch.0.join("original");
    let moved = scratch.0.join("moved");
    let explain = scratch.0.join("explain.jsonl");
    let cold = run_fixture_cli(
        &p.0,
        &store,
        &["build", &format!("--target-dir={}", original.display())],
    )?;
    assert!(
        cold.status.success(),
        "{}",
        String::from_utf8_lossy(&cold.stderr)
    );
    fs::rename(&original, scratch.0.join("retired"))?;
    let warm = run_fixture_cli(
        &p.0,
        &store,
        &[
            "run",
            &format!("--target-dir={}", moved.display()),
            &format!("--explain-file={}", explain.display()),
        ],
    )?;
    assert_eq!(
        warm.status.code(),
        Some(43),
        "{}",
        String::from_utf8_lossy(&warm.stderr)
    );
    assert_object_hit(&explain)
}

#[test]
fn cached_link_resolves_current_path_and_keeps_json_clean() -> Test {
    let p = Project::new()?;
    let scratch = Scratch::new()?;
    let store = scratch.0.join("store");
    let first = scratch.0.join("first");
    let second = scratch.0.join("second");
    fs::create_dir_all(&first)?;
    fs::create_dir(&second)?;
    install_executable(
        &first.join("mycc"),
        "#!/bin/sh\n[ -z \"${CRABINARY_STORAGE_POLICY+x}${CRABINARY_POLICY_LOG+x}\" ] || exit 42\necho linker-banner\necho link >> \"$(dirname \"$0\")/links\"\nexec cc \"$@\"\n",
    )?;
    install_executable(
        &second.join("mycc"),
        "#!/bin/sh\necho second-linker >&2\nexit 1\n",
    )?;
    fs::write(p.0.join("src/main.rs"), "fn main() {}")?;
    let path = std::env::var("PATH")?;
    let build = |dir: &Path, explain: &Path| {
        run_cli_env(
            &p.0,
            &[
                "build",
                "--message-format=json",
                &format!("--explain-file={}", explain.display()),
            ],
            &[
                (
                    "CRABINARY_STORE_DIR",
                    store.to_str().ok_or("non-UTF-8 store")?,
                ),
                ("CRABINARY_STORAGE_POLICY", "174"),
                (
                    "CRABINARY_POLICY_LOG",
                    scratch
                        .0
                        .join("policy.log")
                        .to_str()
                        .ok_or("non-UTF-8 log")?,
                ),
                ("RUSTFLAGS", "-Clinker=mycc"),
                ("PATH", &format!("{}:{path}", dir.display())),
            ],
        )
    };
    for pass in ["cold", "warm"] {
        let explain = scratch.0.join(pass);
        let output = build(&first, &explain)?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = std::str::from_utf8(&output.stdout)?;
        assert!(
            stdout.lines().all(|line| parse_json(line).is_ok()),
            "{stdout}"
        );
        assert_eq!(
            last_json(&output.stdout)?
                .get("success")
                .and_then(Json::as_bool),
            Some(true)
        );
    }
    assert_object_hit(&scratch.0.join("warm"))?;
    assert_eq!(fs::read_to_string(first.join("links"))?, "link\nlink\n");
    let explain = scratch.0.join("switched");
    let output = build(&second, &explain)?;
    assert_eq!(output.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&output.stderr).contains("second-linker"));
    Ok(())
}

#[test]
fn replacing_an_external_object_relinks_without_recompiling_rust() -> Test {
    let p = Project::new()?;
    let scratch = Scratch::new()?;
    fs::create_dir(&scratch.0)?;
    let object = scratch.0.join("custom.o");
    let source = scratch.0.join("value.c");
    fs::write(
        p.0.join("src/main.rs"),
        "unsafe extern \"C\" { safe fn value() -> i32; }\n\
         fn main() { std::process::exit(value()); }\n",
    )?;
    fs::create_dir_all(p.0.join(".cargo"))?;
    let relative = Path::new("..")
        .join(scratch.0.file_name().ok_or("missing scratch name")?)
        .join("custom.o");
    let response = scratch.0.join("inputs.rsp");
    fs::write(&response, format!("{}\n", object.display()))?;
    for arg in [
        object.display().to_string(),
        relative.display().to_string(),
        format!("-Wl,{}", object.display()),
        format!("-Wl,{}", relative.display()),
        format!("-Wl,@{}", response.display()),
    ] {
        fs::write(
            p.0.join(".cargo/config.toml"),
            format!("[build]\nrustflags=['-Clink-arg={arg}']\n"),
        )?;
        let explain = scratch.0.join("explain.jsonl");
        let arg = format!("--explain-file={}", explain.display());
        for value in [13, 17] {
            fs::write(&source, format!("int value(void) {{ return {value}; }}\n"))?;
            let status = std::process::Command::new("cc")
                .arg("-c")
                .arg(&source)
                .arg("-o")
                .arg(&object)
                .status()?;
            assert!(status.success());
            let args = if value == 13 {
                &["run"][..]
            } else {
                &["run", arg.as_str()]
            };
            let output = run_fixture_cli(&p.0, &scratch.0.join("store"), args)?;
            assert_eq!(
                output.status.code(),
                Some(value),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        assert_object_hit(&explain)?;
        fs::remove_file(explain)?;
        fs::remove_file(&object)?;
        let missing = run_fixture_cli(&p.0, &scratch.0.join("store"), &["run"])?;
        assert_eq!(missing.status.code(), Some(101));
    }
    Ok(())
}

#[test]
fn explicit_linker_override_relinks_through_recorded_linker() -> Test {
    let p = Project::new()?;
    let wrapper = p.0.join("tools/link.sh");
    fs::create_dir_all(p.0.join("tools"))?;
    install_executable(
        &wrapper,
        "#!/bin/sh\nprintf 'link\\n' >> \"$(dirname \"$0\")/link.log\"\nexec cc \"$@\"\n",
    )?;
    let flags = format!("-C linker={}", wrapper.display());
    assert_linked_through_wrapper(&p, &[("RUSTFLAGS", flags.as_str())])
}

#[test]
fn configured_target_linker_is_used_for_every_link() -> Test {
    let p = Project::new()?;
    fs::create_dir_all(p.0.join("tools"))?;
    install_executable(
        &p.0.join("tools/link.sh"),
        "#!/bin/sh\nprintf 'link\\n' >> \"$(dirname \"$0\")/link.log\"\nexec cc \"$@\"\n",
    )?;
    fs::create_dir_all(p.0.join(".cargo"))?;
    fs::write(
        p.0.join(".cargo/config.toml"),
        "[target.x86_64-unknown-linux-gnu]\nlinker = \"tools/link.sh\"\n",
    )?;
    assert_linked_through_wrapper(&p, &[])
}

fn assert_linked_through_wrapper(p: &Project, env: &[(&str, &str)]) -> Test {
    let log = p.0.join("tools/link.log");
    let mut links = 0;
    for body in ["l", "m"] {
        fs::write(
            p.0.join("src/lib.rs"),
            format!(
                "#[test]\nfn linked() {{ std::fs::write(\"linker-witness\", \"{body}\").unwrap(); }}\n"
            ),
        )?;
        let output = run_cli_env(&p.0, &["test", "--lib"], env)?;
        assert!(
            output.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(fs::read_to_string(p.0.join("linker-witness"))?, body);
        let seen = fs::read_to_string(&log)?.lines().count();
        assert!(
            seen > links,
            "link of body {body} bypassed the configured linker"
        );
        links = seen;
    }
    Ok(())
}

#[test]
fn json_stream_ends_with_build_finished_success_status() -> Test {
    let p = Project::new()?;
    fs::write(p.0.join("src/lib.rs"), "pub fn ok() {}\n")?;
    let output = run_cli_env(
        &p.0,
        &["test", "--lib", "--no-run", "--message-format=json"],
        &[],
    )?;
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let record = last_json(&output.stdout)?;
    assert_eq!(
        record.get("reason").and_then(Json::as_str),
        Some("build-finished")
    );
    assert_eq!(record.get("success").and_then(Json::as_bool), Some(true));
    fs::write(p.0.join("src/lib.rs"), "pub fn broken( {")?;
    let output = run_cli_env(
        &p.0,
        &["test", "--lib", "--no-run", "--message-format=json"],
        &[],
    )?;
    assert_eq!(output.status.code(), Some(101));
    let record = last_json(&output.stdout)?;
    assert_eq!(record.get("success").and_then(Json::as_bool), Some(false));
    Ok(())
}

#[test]
fn runner_config_is_read_from_invocation_directory() -> Test {
    let p = Project::new()?;
    let script = p.0.join("runner.sh");
    install_executable(
        &script,
        r#"#!/bin/sh
printf '%s\n' "$@" >> "$(dirname "$0")/runner.log"
shift
exec "$@"
"#,
    )?;
    fs::create_dir_all(p.0.join("member/.cargo"))?;
    fs::write(
        p.0.join("member/.cargo/config.toml"),
        format!(
            "[target.x86_64-unknown-linux-gnu]\nrunner = [\"{}\", \"member\"]\n",
            script.display()
        ),
    )?;
    fs::write(p.0.join("src/lib.rs"), "#[test]\nfn member_case() {}\n")?;
    let mut request = p.request(CliCommand::Test, &["--lib", "--target-dir=../target"]);
    request.workspace_root = p.0.join("member");
    let outcome = execute_cli_command(&request)?;
    assert_eq!(outcome.exit_code, 0);
    let log = fs::read_to_string(p.0.join("runner.log"))?;
    assert!(
        log.lines().any(|line| line == "member"),
        "runner log: {log}"
    );
    Ok(())
}

#[test]
fn rustdoc_flags_come_from_cargo_config_when_env_is_unset() -> Test {
    let p = Project::new()?;
    fs::write(
        p.0.join("src/lib.rs"),
        r#"/// ```
/// #[cfg(doc_probe)] compile_error!("config rustdocflags");
/// ```
pub fn f() {}
"#,
    )?;
    fs::create_dir_all(p.0.join(".cargo"))?;
    fs::write(
        p.0.join(".cargo/config.toml"),
        "[build]\nrustdocflags = [\"--cfg\", \"doc_probe\"]\n",
    )?;
    let output = run_cli_env(&p.0, &["test", "--doc"], &[])?;
    assert_eq!(
        output.status.code(),
        Some(101),
        "stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    Ok(())
}

#[test]
fn target_rustdocflags_take_precedence_over_build_rustdocflags() -> Test {
    let p = Project::new()?;
    fs::write(
        p.0.join("src/lib.rs"),
        r#"/// ```
/// #[cfg(doc_probe)] compile_error!("config rustdocflags");
/// ```
pub fn f() {}
"#,
    )?;
    fs::create_dir_all(p.0.join(".cargo"))?;
    fs::write(
        p.0.join(".cargo/config.toml"),
        "[build]\nrustdocflags = [\"--cfg\", \"other_probe\"]\n[target.x86_64-unknown-linux-gnu]\nrustdocflags = [\"--cfg\", \"doc_probe\"]\n",
    )?;
    let output = run_cli_env(&p.0, &["test", "--doc"], &[])?;
    assert_eq!(
        output.status.code(),
        Some(101),
        "stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    Ok(())
}

const EXECUTION_PRODUCT: &str = "execution-output.bin";
const EXECUTION_PRODUCT_LINK: &str = "execution-output-link";
const EXECUTION_PRODUCT_SIZE: u64 = 1_048_576;

fn deduped_block_bytes(paths: &[&Path]) -> std::io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    let mut seen = std::collections::HashSet::new();
    let mut total = 0_u64;
    for path in paths {
        let metadata = fs::metadata(path)?;
        if seen.insert((metadata.dev(), metadata.ino())) {
            total = total.saturating_add(metadata.blocks().saturating_mul(512));
        }
    }
    Ok(total)
}

fn assert_execution_product(product: &Path, link: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let product_metadata = fs::metadata(product)?;
    let link_metadata = fs::metadata(link)?;
    assert_eq!(product_metadata.len(), EXECUTION_PRODUCT_SIZE);
    assert_eq!(link_metadata.len(), EXECUTION_PRODUCT_SIZE);
    assert_eq!(
        (product_metadata.dev(), product_metadata.ino()),
        (link_metadata.dev(), link_metadata.ino())
    );
    Ok(())
}

fn explain_records(report: &Path) -> Result<Vec<Json>, Box<dyn std::error::Error>> {
    let text = fs::read_to_string(report)?;
    let records = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(parse_json)
        .collect::<Result<Vec<Json>, String>>()?;
    Ok(records)
}

fn stage_additional_bytes(report: &Path, stage: &str) -> Result<u64, Box<dyn std::error::Error>> {
    let records = explain_records(report)?;
    let mut matching = records
        .iter()
        .filter(|record| record.get("stage").and_then(Json::as_str) == Some(stage));
    let record = matching
        .next()
        .ok_or_else(|| std::io::Error::other("missing execution stage record"))?;
    assert!(
        matching.next().is_none(),
        "duplicate execution stage records"
    );
    let bytes = record
        .get("additional_bytes")
        .and_then(Json::as_u64)
        .ok_or_else(|| std::io::Error::other("missing additional_bytes"))?;
    Ok(bytes)
}

fn has_non_execution_bytes(report: &Path, stage: &str) -> Result<bool, Box<dyn std::error::Error>> {
    let records = explain_records(report)?;
    Ok(records.iter().any(|record| {
        record.get("stage").and_then(Json::as_str) != Some(stage)
            && record
                .get("additional_bytes")
                .and_then(Json::as_u64)
                .is_some_and(|bytes| bytes > 0)
    }))
}

fn assert_execution_output_accounting(
    setup: fn(&Project) -> Test,
    command: &[&str],
    stage: &str,
) -> Test {
    let project = Project::new()?;
    let scratch = Scratch::new()?;
    fs::create_dir_all(&scratch.0)?;
    setup(&project)?;
    let store = scratch.0.join("store");
    let product = project.0.join(EXECUTION_PRODUCT);
    let link = project.0.join(EXECUTION_PRODUCT_LINK);
    let first_report = scratch.0.join("first.jsonl");
    let second_report = scratch.0.join("second.jsonl");
    let invoke = |report: &Path| -> Result<std::process::Output, Box<dyn std::error::Error>> {
        let report = report
            .to_str()
            .ok_or_else(|| std::io::Error::other("non-UTF-8 report path"))?;
        let mut args = command.to_vec();
        args.push("--explain-file");
        args.push(report);
        run_fixture_cli(&project.0, &store, &args)
    };
    let first = invoke(&first_report)?;
    assert_eq!(
        first.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&first.stdout),
        String::from_utf8_lossy(&first.stderr)
    );
    assert_execution_product(&product, &link)?;
    let measured = deduped_block_bytes(&[&product, &link])?;
    assert_eq!(stage_additional_bytes(&first_report, stage)?, measured);
    assert!(has_non_execution_bytes(&first_report, stage)?);
    let second = invoke(&second_report)?;
    assert_eq!(
        second.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&second.stdout),
        String::from_utf8_lossy(&second.stderr)
    );
    assert_execution_product(&product, &link)?;
    assert_eq!(stage_additional_bytes(&second_report, stage)?, 0);
    assert_eq!(deduped_block_bytes(&[&product, &link])?, measured);
    Ok(())
}

const EXECUTION_PRODUCT_PROGRAM: &str = r#"fn write_execution_product() {
    let product = "execution-output.bin";
    let link = "execution-output-link";
    let complete =
        std::fs::metadata(product).is_ok_and(|metadata| metadata.len() == 1_048_576);
    if !complete {
        std::fs::write(product, vec![b'x'; 1_048_576]).unwrap();
    }
    if std::fs::metadata(link).is_err() {
        std::fs::hard_link(product, link).unwrap();
    }
}
"#;

fn write_execution_product_program(project: &Project, file: &str, wrapper: &str) -> Test {
    fs::write(
        project.0.join(file),
        format!("{EXECUTION_PRODUCT_PROGRAM}{wrapper}"),
    )?;
    Ok(())
}

#[test]
fn run_execution_bytes_count_new_product_once_despite_hard_link() -> Test {
    assert_execution_output_accounting(
        |project| {
            write_execution_product_program(
                project,
                "src/main.rs",
                "fn main() { write_execution_product(); }\n",
            )
        },
        &["run", "--locked", "--target-dir=target"],
        "run",
    )
}

#[test]
fn test_execution_bytes_count_new_product_once_despite_hard_link() -> Test {
    assert_execution_output_accounting(
        |project| {
            write_execution_product_program(
                project,
                "src/lib.rs",
                "#[test]\nfn writes_execution_product() { write_execution_product(); }\n",
            )
        },
        &["test", "--lib", "--locked", "--target-dir=target"],
        "test",
    )
}
