use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;

#[test]
fn flag_like_input_after_terminator_compiles_as_input() -> io::Result<()> {
    check_terminator()
}

#[test]
fn forced_reference_metadata_only_flag_like_input_succeeds() -> io::Result<()> {
    check_metadata_only_forced_reference()
}

fn check_terminator() -> io::Result<()> {
    let root = super::scratch::directory("terminator")?;
    for (index, (input, extra)) in [
        ("--print=cfg", &["--", "--print=cfg"][..]),
        ("unit.rs", &["-L", "--print=cfg", "unit.rs"][..]),
        ("unit.rs", &["-L", "--", "unit.rs"][..]),
    ]
    .into_iter()
    .enumerate()
    {
        compare_case(root.as_path(), index, input, extra)?;
    }
    Ok(())
}

fn check_metadata_only_forced_reference() -> io::Result<()> {
    let scratch = super::scratch::directory("forced-reference-metadata-only")?;
    let root = scratch.as_path();
    fs::write(root.join("--emit=link"), "pub fn value() -> u32 { 7 }\n")?;
    let reference_dir = root.join("reference");
    fs::create_dir_all(&reference_dir)?;
    let argv = [
        "-Cpanic=abort",
        "-Cinstrument-coverage",
        "-Cembed-bitcode=no",
        "--crate-name",
        "guard",
        "--crate-type=rlib",
        "--emit=metadata",
    ];

    let pin_output = Command::new(super::toolchain_rustc())
        .current_dir(root)
        .args(argv)
        .arg("--out-dir")
        .arg(&reference_dir)
        .arg(format!("--emit=dep-info={}", root.join("inputs").display()))
        .args(["-Csave-temps=yes", "--", "--emit=link"])
        .output()?;
    let role_output = super::role(root)
        .env("CRABINARY_FORCE_LANE", "ReferenceCode")
        .args(argv)
        .args(["--", "--emit=link"])
        .output()?;

    assert!(
        pin_output.status.success(),
        "pinned rustc: {}",
        String::from_utf8_lossy(&pin_output.stderr)
    );
    assert_eq!(
        role_output.status,
        pin_output.status,
        "forced reference role: {}",
        String::from_utf8_lossy(&role_output.stderr)
    );
    assert_eq!(role_output.stdout, pin_output.stdout);
    assert_eq!(role_output.stderr, pin_output.stderr);

    let pin_rmeta = fs::read(reference_dir.join("libguard.rmeta"))?;
    let role_rmeta = fs::read(root.join("libguard.rmeta"))?;
    assert_ne!(pin_rmeta.as_slice(), b"");
    assert_eq!(role_rmeta, pin_rmeta);
    assert!(
        !root.join("libguard.rlib").exists(),
        "unexpected libguard.rlib in {}",
        root.display()
    );
    assert!(
        !reference_dir.join("libguard.rlib").exists(),
        "unexpected libguard.rlib in {}",
        reference_dir.display()
    );
    Ok(())
}

fn compare_case(root: &Path, index: usize, input: &str, extra: &[&str]) -> io::Result<()> {
    let pin_dir = root.join(format!("{index}-pin"));
    let role_dir = root.join(format!("{index}-role"));
    fs::create_dir(&pin_dir)?;
    fs::create_dir(&role_dir)?;
    fs::write(pin_dir.join(input), "pub fn value() -> u32 { 7 }\n")?;
    fs::write(role_dir.join(input), "pub fn value() -> u32 { 7 }\n")?;
    compile(&pin_dir, Command::new(super::toolchain_rustc()), extra)?;
    compile(&role_dir, super::role(&role_dir), extra)?;
    assert_eq!(consume(&role_dir)?, consume(&pin_dir)?, "{extra:?}");
    Ok(())
}

fn compile(dir: &Path, mut compiler: Command, extra: &[&str]) -> io::Result<()> {
    let output = compiler
        .current_dir(dir)
        .args([
            "--edition=2024",
            "-Cpanic=abort",
            "--crate-name",
            "guard",
            "--crate-type=rlib",
        ])
        .args(extra)
        .output()?;
    assert!(
        output.status.success(),
        "{extra:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stdout.is_empty(),
        "{extra:?}: stdout: {} stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let lib = dir.join("libguard.rlib");
    assert!(fs::metadata(&lib)?.len() > 0, "missing {}", lib.display());
    Ok(())
}

fn consume(dir: &Path) -> io::Result<Vec<u8>> {
    fs::write(
        dir.join("consumer.rs"),
        "fn main() { println!(\"{}\", guard::value()); }\n",
    )?;
    let bin = dir.join("consumer");
    let output = Command::new(super::toolchain_rustc())
        .current_dir(dir)
        .args(["--edition=2024", "-Cpanic=abort"])
        .arg(format!(
            "--extern=guard={}",
            dir.join("libguard.rlib").display()
        ))
        .args(["consumer.rs", "-o"])
        .arg(&bin)
        .output()?;
    assert!(
        output.status.success(),
        "consumer for {}: {}",
        dir.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    let run = Command::new(&bin).current_dir(dir).output()?;
    assert!(run.status.success(), "running consumer: {run:?}");
    Ok(run.stdout)
}
