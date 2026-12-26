//! Generated code, linked into a host built by the pinned compiler, behaves
//! like the same Rust program, and its frames unwind (S1 tasks 14 and 15).

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::fixture::Fixture;
use super::programs;
use instance::key::{OptLevel, Options};
use receipt::capability::capability_for_generate_construct;

const HOST: &str = r#"
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU32, Ordering};

static CLEANUPS: AtomicU32 = AtomicU32::new(0);

#[unsafe(no_mangle)]
pub fn host_panic() {
    panic!("from host");
}

#[unsafe(no_mangle)]
pub fn host_cleanup() {
    CLEANUPS.fetch_add(1, Ordering::SeqCst);
}

unsafe extern "Rust" {
    safe fn gen_unwinds();
    safe fn gen_catches(f: fn(*mut u8), data: *mut u8, c: fn(*mut u8, *mut u8)) -> bool;
    safe fn gen_arithmetic(n: u64) -> u64;
    safe fn gen_swaps(a: u64, b: u64) -> (u64, u64);
    safe fn gen_triples(x: u64) -> [u64; 3];
}

fn arithmetic(n: u64) -> u64 {
    let mut acc = 0u64;
    for i in 0..n {
        acc = acc.wrapping_add(i);
    }
    let old = acc;
    acc = acc.wrapping_add(1);
    let table = 22u64;
    let element = [acc; 20][19];
    let wide = u128::from(element).wrapping_mul(u128::from(element)) / 7;
    let float = (wide as u64 as f64).sqrt();
    (float as u64).rotate_left(13) ^ old ^ table
}

fn panics(data: *mut u8) {
    // SAFETY: the test passes a live u8.
    unsafe { *data += 1 };
    panic!("caught by generated code");
}

fn returns(data: *mut u8) {
    // SAFETY: the test passes a live u8.
    unsafe { *data += 1 };
}

fn record(data: *mut u8, exception: *mut u8) {
    assert!(!exception.is_null());
    // SAFETY: the test passes a live u8.
    unsafe { *data += 10 };
}

fn main() {
    let unwound = catch_unwind(AssertUnwindSafe(|| gen_unwinds()));
    let payload = unwound.expect_err("panic passes the generated frame");
    assert_eq!(payload.downcast_ref::<&str>(), Some(&"from host"));
    assert_eq!(CLEANUPS.load(Ordering::SeqCst), 1);
    let mut state = 0u8;
    assert!(!gen_catches(returns, &mut state, record));
    assert_eq!(state, 1);
    assert!(gen_catches(panics, &mut state, record));
    assert_eq!(state, 12);
    for n in [0, 1, 2, 1000, 100_000] {
        assert_eq!(gen_arithmetic(n), arithmetic(n), "n = {n}");
    }
    assert_eq!(gen_swaps(3, 9), (9, 3));
    assert_eq!(gen_triples(5), [5, 5, 5]);
    println!("ok");
}
"#;

fn run(command: &mut Command) -> io::Result<String> {
    let output = command.output()?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr);
    if output.status.success() {
        return Ok(stdout);
    }
    Err(io::Error::other(format!(
        "{command:?} failed: {}\n{stdout}{stderr}",
        output.status
    )))
}

/// `readelf` reads the frame and line tables of every object without warnings.
fn readable(object: &Path) -> io::Result<()> {
    for dump in ["--debug-dump=frames", "--debug-dump=decodedline"] {
        let output = Command::new("readelf").arg(dump).arg(object).output()?;
        if !output.status.success() || !output.stderr.is_empty() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(io::Error::other(format!("{dump}: {stderr}")));
        }
    }
    Ok(())
}

fn objects(directory: &Path, fixtures: Vec<Fixture>) -> io::Result<Vec<PathBuf>> {
    fixtures
        .into_iter()
        .enumerate()
        .map(|(index, fixture)| {
            let path = directory.join(format!("{index}.o"));
            std::fs::write(&path, fixture.object()?)?;
            readable(&path)?;
            Ok(path)
        })
        .collect()
}

fn build_and_run(directory: &Path, fixtures: Vec<Fixture>, host: &str) -> io::Result<()> {
    let objects = objects(directory, fixtures)?;
    let source = directory.join("host.rs");
    let binary = directory.join("host");
    std::fs::write(&source, host)?;
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let mut compile = Command::new(rustc);
    compile.args(["--edition", "2024", "-C", "panic=unwind", "-o"]);
    compile.arg(&binary).arg(&source);
    for object in &objects {
        compile.arg("-C");
        compile.arg(format!("link-arg={}", object.display()));
    }
    run(&mut compile)?;
    let stdout = run(&mut Command::new(&binary))?;
    assert_eq!(stdout, "ok\n");
    Ok(())
}

/// Links the objects of `fixtures` into `host`, which must print `ok`.
pub(super) fn link_and_run(name: &str, fixtures: Vec<Fixture>, host: &str) -> io::Result<()> {
    let directory = std::env::temp_dir().join(format!("generate-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&directory)?;
    let result = build_and_run(&directory, fixtures, host);
    std::fs::remove_dir_all(&directory)?;
    result
}

fn check_generated_code() -> io::Result<()> {
    let fixtures = vec![
        programs::unwinds(),
        programs::catches(),
        programs::arithmetic(),
        programs::swaps(),
        programs::triples(),
    ];
    link_and_run("exec", fixtures, HOST)
}

#[test]
fn generated_code_runs_and_unwinds_like_rust() -> io::Result<()> {
    check_generated_code()
}

fn check_llvm_call_is_a_miss() -> io::Result<()> {
    let (raw, pin) = programs::calls_llvm_intrinsic().raw();
    let (verified, abis) = instance::verify::verify(raw, &pin).map_err(io::Error::other)?;
    let options = Options {
        debug_lines: false,
        enable_verifier: true,
        opt_level: OptLevel::Speed,
        regalloc_checker: false,
    };
    match crate::generate(verified, abis, options) {
        Err(capability) if capability == capability_for_generate_construct("unknown") => Ok(()),
        _ => Err(io::Error::other("llvm intrinsic call lowered")),
    }
}

#[test]
fn llvm_intrinsic_calls_are_a_capability_miss() -> io::Result<()> {
    check_llvm_call_is_a_miss()
}
