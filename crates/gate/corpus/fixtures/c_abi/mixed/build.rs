use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::Command;

fn run(program: &str, args: &[&std::ffi::OsStr]) -> Result<(), Box<dyn std::error::Error>> {
    let status = Command::new(program).args(args).status()?;
    if status.success() {
        return Ok(());
    }
    Err(format!("{program} exited with {status}").into())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out = PathBuf::from(std::env::var("OUT_DIR")?);
    let object = out.join("helper.o");
    let archive = out.join("libhelper.a");
    run("cc", &["-c".as_ref(), "c/helper.c".as_ref(), "-o".as_ref(), object.as_os_str()])?;
    run("ar", &["rcs".as_ref(), archive.as_os_str(), object.as_os_str()])?;
    let mut text = String::new();
    writeln!(text, "cargo:rerun-if-changed=c/helper.c")?;
    writeln!(text, "cargo:rustc-link-search={}", out.display())?;
    writeln!(text, "cargo:rustc-link-lib=static=helper")?;
    print!("{text}");
    Ok(())
}
