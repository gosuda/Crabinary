use std::fs::{self, File, Permissions};
use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::{Command, Output};
use std::time::SystemTime;

/// Directory mtime detects temporary entries even for a privileged caller.
#[test]
fn terminal_and_print_queries_need_no_writable_working_directory() -> io::Result<()> {
    check_queries()
}

fn check_queries() -> io::Result<()> {
    let root = super::scratch::directory("print-queries")?;
    let cwd = root.join("source");
    fs::create_dir(&cwd)?;
    fs::set_permissions(&cwd, Permissions::from_mode(0o500))?;
    File::open(&cwd)?.set_modified(SystemTime::UNIX_EPOCH)?;
    compare_queries(root.as_path(), &cwd)
}

fn compare_queries(root: &Path, cwd: &Path) -> io::Result<()> {
    let response = root.join("response.rsp");
    fs::write(&response, b"--print=sysroot\r\n")?;
    let modified = fs::metadata(cwd)?.modified()?;
    for args in [
        &["--print", "sysroot"][..],
        &[
            "-",
            "--crate-name",
            "___",
            "--crate-type=bin",
            "--print=file-names",
            "--print=sysroot",
            "--print=target-libdir",
        ],
        &["--help"][..],
        &["--version"][..],
        &["-vh"][..],
        &["-vV"][..],
        &["--explain", "E0308"][..],
        &["-Chelp"][..],
        &["-Whelp"][..],
        &["--emit=link", "--print=sysroot"][..],
        &["-L", "--", "--print=sysroot"][..],
        &["@../response.rsp"][..],
    ] {
        let expected = query(Command::new(super::toolchain_rustc()), cwd, args)?;
        assert_ne!(expected.stdout.as_slice(), b"");
        let actual = query(super::role(root), cwd, args)?;
        assert_eq!(actual, expected, "{args:?}");
        assert!(fs::read_dir(cwd)?.next().is_none(), "{args:?}");
        assert_eq!(fs::metadata(cwd)?.modified()?, modified, "{args:?}");
    }
    compare_forced_queries(root, cwd, &response, modified)
}

fn compare_forced_queries(
    root: &Path,
    cwd: &Path,
    response: &Path,
    modified: SystemTime,
) -> io::Result<()> {
    for contents in ["--print=sysroot\r\n", "--help\n-vCopt-level=1\n"] {
        fs::write(response, contents)?;
        let args = &["@../response.rsp"];
        let mut forced = super::role(root);
        forced.env("CRABINARY_FORCE_LANE", "ReferenceCode");
        let expected = query(Command::new(super::toolchain_rustc()), cwd, args)?;
        assert_eq!(query(forced, cwd, args)?, expected);
        assert_eq!(fs::metadata(cwd)?.modified()?, modified);
    }
    Ok(())
}

fn query(mut compiler: Command, cwd: &Path, args: &[&str]) -> io::Result<Output> {
    let output = compiler
        .current_dir(cwd)
        .args(["--edition=2024", "-Cpanic=abort"])
        .args(args)
        .output()?;
    assert!(output.status.success(), "{compiler:?}: {output:?}");
    Ok(output)
}
