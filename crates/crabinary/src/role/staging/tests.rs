use platform::fs::symlink;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use super::{Staging, scratch};

#[test]
fn collisions_preserve_foreign_outputs() -> io::Result<()> {
    check_collisions()
}

fn check_collisions() -> io::Result<()> {
    let root = scratch::directory("collision")?;
    let first = root.join("first");
    let second = root.join("second");
    let args = [
        OsString::from("-o"),
        first.join("app").into_os_string(),
        OsString::from("--out-dir"),
        second.clone().into_os_string(),
    ];
    let private = PathBuf::from(&Staging::new(&args[2..])?.args[1]);
    fs::create_dir(&private)?;
    fs::write(private.join("unit.o"), b"foreign")?;
    fs::write(second.join("unit.o"), b"installed")?;
    check_rejection(&args, &first, &private)?;

    let target = root.join("caller");
    fs::rename(&private, &target)?;
    symlink(&target, &private)?;
    check_rejection(&args, &first, &private)
}

fn check_rejection(args: &[OsString], first: &Path, private: &Path) -> io::Result<()> {
    let error = Staging::new(args).err();
    assert_eq!(fs::read(private.join("unit.o"))?, b"foreign");
    assert_eq!(fs::read(Path::new(&args[3]).join("unit.o"))?, b"installed");
    assert!(fs::read_dir(first)?.next().is_none());
    assert_eq!(error.map(|e| e.kind()), Some(io::ErrorKind::AlreadyExists));
    Ok(())
}

#[test]
fn aliased_outputs_survive_only_publication() -> io::Result<()> {
    check_alias()
}

fn check_alias() -> io::Result<()> {
    let root = scratch::directory("alias")?;
    let real = root.join("real");
    let alias = root.join("alias");
    fs::create_dir(&real)?;
    symlink(&real, &alias)?;
    fs::write(real.join("app"), b"old")?;
    let args = [
        OsString::from("--out-dir"),
        real.clone().into_os_string(),
        OsString::from("-o"),
        alias.join("app").into_os_string(),
    ];
    drop(stage_outputs(&args)?);
    assert_eq!(fs::read(real.join("app"))?, b"old");
    assert_eq!(fs::read_dir(&real)?.count(), 1);

    let attempt = stage_outputs(&args)?;
    assert_eq!(attempt.publish(), Ok(()));
    assert_eq!(fs::read(real.join("app"))?, b"new");
    assert_eq!(fs::read(real.join("unit.rcgu.o"))?, b"object");
    assert_eq!(fs::read_dir(real)?.count(), 2);
    Ok(())
}

fn stage_outputs(args: &[OsString]) -> io::Result<Staging> {
    let attempt = Staging::new(args)?;
    fs::write(Path::new(&attempt.args[1]).join("unit.rcgu.o"), b"object")?;
    fs::write(&attempt.args[3], b"new")?;
    if let Some(capture) = &attempt.capture {
        fs::write(&capture.path, format!("{}: \n\n", capture.path.display()))?;
    }
    Ok(attempt)
}

/// Publishing must preserve link bytes and rebase only dependency targets.
/// Suffix-based dispatch rejects the binary and leaves the text target private.
#[test]
fn publication_uses_emission_kind_not_extension() -> io::Result<()> {
    check_emissions()
}

fn check_emissions() -> io::Result<()> {
    let root = scratch::directory("emit-kinds")?;
    let binary = root.join("app.d");
    let deps = root.join("deps.txt");
    let args = [
        OsString::from("--emit=link"),
        OsString::from("-o"),
        binary.clone().into_os_string(),
        format!("--emit=dep-info={}", deps.display()).into(),
    ];
    let attempt = Staging::new(&args)?;
    let staged = Path::new(&attempt.args[2]);
    let source = staged.with_file_name("input.rs");
    fs::write(staged, b"\xff\0\x80")?;
    fs::write(
        staged.with_file_name("deps.txt"),
        format!("{}: {}\n", staged.display(), source.display()),
    )?;
    assert_eq!(attempt.publish(), Ok(()));
    assert_eq!(fs::read(&binary)?, b"\xff\0\x80");
    assert_eq!(
        fs::read_to_string(deps)?,
        format!("{}: {}\n", binary.display(), source.display())
    );
    Ok(())
}

/// A single unnamed dependency output follows -o even without the .d suffix.
#[test]
fn single_output_rebases_dependency_target() -> io::Result<()> {
    check_single_output()
}

fn check_single_output() -> io::Result<()> {
    let root = scratch::directory("single-dep-info")?;
    let deps = root.join("only.txt");
    let args = [
        OsString::from("--emit=dep-info"),
        OsString::from("-o"),
        deps.clone().into_os_string(),
    ];
    let attempt = Staging::new(&args)?;
    let staged = Path::new(&attempt.args[2]);
    fs::write(staged, format!("{}: lib.rs\n", staged.display()))?;
    assert_eq!(attempt.publish(), Ok(()));
    assert_eq!(
        fs::read_to_string(&deps)?,
        format!("{}: lib.rs\n", deps.display())
    );
    Ok(())
}

/// A conflict anywhere in a staged batch leaves every destination unchanged.
/// Publishing one directory at a time would replace the sentinel and leak
/// the retained object before discovering the directory at the link path.
#[test]
fn late_conflict_preserves_the_whole_output_set() -> io::Result<()> {
    check_late_conflict()
}

fn check_late_conflict() -> io::Result<()> {
    let root = scratch::directory("late-conflict")?;
    let first = root.join("a");
    let deps = first.join("app.d");
    let link = root.join("z/app");
    fs::create_dir_all(&link)?;
    let args = [
        OsString::from("--out-dir"),
        first.clone().into_os_string(),
        OsString::from("-o"),
        link.clone().into_os_string(),
        format!("--emit=dep-info={},link", deps.display()).into(),
    ];
    let attempt = stage_outputs(&args)?;
    fs::write(&deps, b"sentinel")?;
    fs::write(Path::new(&attempt.args[1]).join("app.d"), b"new: main.rs\n")?;

    assert_eq!(attempt.publish(), Err(link.clone()));
    assert_eq!(fs::read(deps)?, b"sentinel");
    assert_eq!(fs::read_dir(first)?.count(), 1);
    assert!(link.is_dir());
    Ok(())
}

fn compile(root: &Path, args: &[OsString]) -> io::Result<Output> {
    let compiler =
        platform::artifact::toolchain_executable(&platform::host::pin_directory(), "rustc");
    let output = Command::new(compiler)
        .current_dir(root)
        .args(args)
        .output()?;
    assert!(output.status.success(), "{:?}", output.stderr);
    Ok(output)
}

fn module_inputs(root: &Path) -> io::Result<Vec<OsString>> {
    let source = root.join("input.rs");
    fs::write(
        &source,
        concat!(
            "#[path=\"value table.rs\"] pub mod table;\n",
            "pub fn v() -> &'static str { ",
            "option_env!(\"CRABINARY_STAGING_INPUT\").unwrap_or(\"absent\") }",
        ),
    )?;
    fs::write(root.join("value table.rs"), "pub fn value() {}")?;
    Ok(vec!["--crate-type=lib".into(), source.into_os_string()])
}

/// Every source named by the compiler is protected at publication, even
/// through an alias. Checking argv alone replaces the module or its alias
/// and the prior dependency file instead of rejecting the entire batch.
#[test]
fn imported_sources_block_the_whole_install() -> io::Result<()> {
    check_imported_sources()
}

fn check_imported_sources() -> io::Result<()> {
    let root = scratch::directory("imported-sources")?;
    let args = module_inputs(&root)?;
    let module = root.join("value table.rs");
    let alias = root.join("output");
    let deps = root.join("previous");
    fs::hard_link(&module, &alias)?;
    fs::write(&deps, b"previous dependencies")?;
    for destination in [&module, &alias] {
        check_collision_modes(&root, &args, destination, &deps)?;
    }
    Ok(())
}

fn check_collision_modes(
    root: &Path,
    args: &[OsString],
    destination: &Path,
    deps: &Path,
) -> io::Result<()> {
    let named = format!("--emit=link,dep-info={}", deps.display());
    for flag in [
        None,
        Some("--emit=link"),
        Some(named.as_str()),
        Some("--emit=dep-info=-,link"),
    ] {
        let mut args = args.to_vec();
        args.extend([OsString::from("-o"), destination.as_os_str().to_owned()]);
        args.extend(flag.map(OsString::from));
        let attempt = Staging::new(&args)?;
        let output = compile(root, &attempt.args)?;
        assert_eq!(output.stdout, b"");
        let mut stdout = Vec::new();
        assert_eq!(attempt.publish_to(&mut stdout), Err(destination.to_owned()));
        assert_eq!(stdout, b"");
        assert_eq!(fs::read(destination)?, b"pub fn value() {}");
        assert_eq!(fs::read(deps)?, b"previous dependencies");
    }
    Ok(())
}

/// Publication must deliver exactly the direct compiler's stdout. Merely
/// redirecting dep-info adds a self-rule, and streaming it leaks on discard.
#[test]
fn dependency_stdout_waits_for_publication_and_matches_the_pin() -> io::Result<()> {
    check_stdout()
}

fn check_stdout() -> io::Result<()> {
    let root = scratch::directory("dependency-stdout")?;
    let mut args = module_inputs(&root)?;
    args.push("--emit=dep-info=-,link".into());
    args.push("-o".into());
    args.push(root.join("public link.d").into_os_string());
    compare_stdout(&root, &args)?;
    args[2] = "--emit=dep-info".into();
    args[4] = "-".into();
    compare_stdout(&root, &args)
}

fn compare_stdout(root: &Path, args: &[OsString]) -> io::Result<()> {
    let expected = compile(root, args)?.stdout;
    assert_ne!(expected, b"");
    let attempt = Staging::new(args)?;
    assert_eq!(compile(root, &attempt.args)?.stdout, b"");
    let mut stdout = Vec::new();
    assert_eq!(attempt.publish_to(&mut stdout), Ok(()));
    assert_eq!(stdout, expected);
    Ok(())
}

/// An implicit link still installs one library and reports only its bytes.
/// A private inventory treated as an output adds a second file or digest.
#[test]
fn private_inventory_is_not_an_artifact() -> io::Result<()> {
    check_private_inventory()
}

fn check_private_inventory() -> io::Result<()> {
    let root = scratch::directory("private-inventory")?;
    let mut args = module_inputs(&root)?;
    let out = root.join("out");
    let link = out.join("app.d");
    args.push("-o".into());
    args.push(link.clone().into_os_string());
    let attempt = Staging::new(&args)?;
    assert_eq!(compile(&root, &attempt.args)?.stdout, b"");
    let report = attempt.publish_report();
    let bytes = fs::read(&link)?;
    assert_eq!(report, Ok(vec![(link, super::Digest::of(&bytes))]));
    assert_eq!(fs::read_dir(out)?.count(), 1);
    Ok(())
}

/// On a failed stdout delivery, restore every prior destination and leave
/// unrelated files alone. A failed write after a one-way install loses
/// the old link even though publication returned an error.
#[test]
fn failed_dependency_stream_restores_installed_files() -> io::Result<()> {
    check_stream_failure()
}

fn check_stream_failure() -> io::Result<()> {
    let root = scratch::directory("stream-rollback")?;
    let mut args = module_inputs(&root)?;
    let link = root.join("previous");
    let neighbor = root.join("previous.d");
    fs::write(&link, b"old link")?;
    fs::write(&neighbor, b"not requested")?;
    let mut read_only = fs::File::open(&neighbor)?;
    args.push("--emit=link,dep-info=-".into());
    args.push("-o".into());
    args.push(link.clone().into_os_string());
    let attempt = Staging::new(&args)?;
    assert_eq!(compile(&root, &attempt.args)?.stdout, b"");
    assert_eq!(attempt.publish_to(&mut read_only), Err(PathBuf::from("-")));
    assert_eq!(fs::read(link)?, b"old link");
    assert_eq!(fs::read(neighbor)?, b"not requested");
    Ok(())
}
