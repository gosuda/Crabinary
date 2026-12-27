use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use instance::key::OptLevel;
use instance::mir::BinaryOp;

use super::compile_overflow;
use crate::tests::object_bytes;

#[cfg(target_os = "linux")]
const HOST_TRIPLE: &str = "x86_64-unknown-linux-gnu";
#[cfg(target_os = "windows")]
const HOST_TRIPLE: &str = "x86_64-pc-windows-msvc";
#[cfg(target_os = "macos")]
const HOST_TRIPLE: &str = "x86_64-apple-darwin";

const OBJ_EXT: &str = if cfg!(windows) { "obj" } else { "o" };

const CASES: [(&str, bool, OptLevel, bool); 4] = [
    ("u128_mul_ovf_none", false, OptLevel::None, false),
    ("i128_mul_ovf_none", true, OptLevel::None, false),
    ("u128_mul_ovf_speed", false, OptLevel::Speed, true),
    ("i128_mul_ovf_speed", true, OptLevel::Speed, true),
];

const DRIVER_SOURCE: &str = r#"
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug)]
struct OutPair {
    lo: u64,
    hi: u64,
    ovf: u8,
    pad: [u8; 15],
}

unsafe extern "C" {
    fn u128_mul_ovf_none(out: *mut OutPair, lhs_lo: u64, lhs_hi: u64, rhs_lo: u64, rhs_hi: u64);
    fn i128_mul_ovf_none(out: *mut OutPair, lhs_lo: u64, lhs_hi: u64, rhs_lo: u64, rhs_hi: u64);
    fn u128_mul_ovf_speed(out: *mut OutPair, lhs_lo: u64, lhs_hi: u64, rhs_lo: u64, rhs_hi: u64);
    fn i128_mul_ovf_speed(out: *mut OutPair, lhs_lo: u64, lhs_hi: u64, rhs_lo: u64, rhs_hi: u64);
}

type MulFn = unsafe extern "C" fn(*mut OutPair, u64, u64, u64, u64);

fn call_mul(func: MulFn, lhs: u128, rhs: u128) -> (u128, u8) {
    let mut out = OutPair {
        lo: 0xDEAD_BEEF_DEAD_BEEF,
        hi: 0xDEAD_BEEF_DEAD_BEEF,
        ovf: 0xAA,
        pad: [0x55; 15],
    };
    unsafe {
        func(
            &mut out,
            lhs as u64,
            (lhs >> 64) as u64,
            rhs as u64,
            (rhs >> 64) as u64,
        );
    }
    assert!(
        out.pad.iter().all(|&byte| byte == 0x55),
        "padding overwritten for lhs={lhs:#x} rhs={rhs:#x}: {:?}",
        out.pad
    );
    let value = u128::from(out.lo) | (u128::from(out.hi) << 64);
    (value, out.ovf)
}

fn check_u128(name: &str, func: MulFn, cases: &[(u128, u128)]) {
    for &(lhs, rhs) in cases {
        let expected = lhs.overflowing_mul(rhs);
        let (got_value, got_ovf) = call_mul(func, lhs, rhs);
        assert!(
            got_ovf <= 1,
            "{name}: non-bool overflow byte {got_ovf:#x} for lhs={lhs:#x} rhs={rhs:#x}"
        );
        assert_eq!(
            (got_value, got_ovf != 0),
            expected,
            "{name} mismatch for u128 lhs={lhs:#x} rhs={rhs:#x}"
        );
    }
}

fn check_i128(name: &str, func: MulFn, cases: &[(i128, i128)]) {
    for &(lhs, rhs) in cases {
        let expected = lhs.overflowing_mul(rhs);
        let (got_raw, got_ovf) = call_mul(func, lhs as u128, rhs as u128);
        assert!(
            got_ovf <= 1,
            "{name}: non-bool overflow byte {got_ovf:#x} for lhs={lhs:#x} rhs={rhs:#x}"
        );
        assert_eq!(
            (got_raw as i128, got_ovf != 0),
            expected,
            "{name} mismatch for i128 lhs={lhs} ({lhs:#x}) rhs={rhs} ({rhs:#x})"
        );
    }
}

struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn next_u128_mixed(&mut self) -> u128 {
        match self.next_u64() % 4 {
            0 => u128::from(self.next_u64()),
            1 => u128::from(self.next_u64()) << 64,
            2 => u128::from(self.next_u64()) | (u128::from(self.next_u64() & 0xF) << 64),
            _ => u128::from(self.next_u64()) | (u128::from(self.next_u64()) << 64),
        }
    }
}

fn unsigned_cases() -> Vec<(u128, u128)> {
    let vals: [u128; 29] = [
        0,
        1,
        2,
        3,
        7,
        15,
        0xffff_ffff,
        0x1_0000_0000,
        0x1_0000_0001,
        i64::MAX as u128,
        1u128 << 63,
        (1u128 << 63) + 1,
        u64::MAX as u128,
        1u128 << 64,
        (1u128 << 64) + 1,
        (1u128 << 64) + 2,
        (1u128 << 64) + u64::MAX as u128,
        (2u128 << 64) - 1,
        2u128 << 64,
        1u128 << 65,
        1u128 << 96,
        (1u128 << 127) - 1,
        1u128 << 127,
        (1u128 << 127) + 1,
        u128::MAX - 1,
        u128::MAX,
        0x0123_4567_89ab_cdef_fedc_ba98_7654_3210,
        0x0000_0000_0000_0001_ffff_ffff_ffff_ffff,
        0x8000_0000_0000_0000_8000_0000_0000_0000,
    ];
    let mut cases = Vec::with_capacity(vals.len() * vals.len() + 8);
    for &lhs in &vals {
        for &rhs in &vals {
            cases.push((lhs, rhs));
        }
    }
    let edges: [(u128, u128); 8] = [
        ((1u128 << 64) | 0xffff_ffff_ffff_ffff, u64::MAX as u128),
        (u64::MAX as u128, (1u128 << 64) | 0xffff_ffff_ffff_ffff),
        ((0xffff_ffff_ffff_fffe_u128 << 64) | 1, 2),
        ((0x7fff_ffff_ffff_ffff_u128 << 64) | (1u128 << 63), 2),
        ((0x8000_0000_0000_0000_u128 << 64) | 1, 2),
        (0x0000_0000_0000_0001_ffff_ffff_ffff_ffff, 2),
        (
            0x0000_0000_0000_0001_0000_0000_0000_0001,
            0x0000_0000_0000_0001_ffff_ffff_ffff_ffff,
        ),
        (0x5555_5555_5555_5555_aaaa_aaaa_aaaa_aaaa, 3),
    ];
    cases.extend_from_slice(&edges);
    cases
}

fn signed_cases() -> Vec<(i128, i128)> {
    let vals: [i128; 41] = [
        0,
        1,
        -1,
        2,
        -2,
        3,
        -3,
        7,
        -7,
        i32::MAX as i128,
        i32::MIN as i128,
        u32::MAX as i128,
        -(u32::MAX as i128),
        1i128 << 32,
        -(1i128 << 32),
        i64::MAX as i128,
        i64::MIN as i128,
        (i64::MAX as i128) + 1,
        -((i64::MAX as i128) + 1),
        u64::MAX as i128,
        -(u64::MAX as i128),
        1i128 << 64,
        -(1i128 << 64),
        (1i128 << 64) + 1,
        -((1i128 << 64) + 1),
        (1i128 << 64) - 1,
        -((1i128 << 64) - 1),
        (1i128 << 63) + 1,
        -((1i128 << 63) + 1),
        1i128 << 96,
        -(1i128 << 96),
        1i128 << 126,
        -(1i128 << 126),
        i128::MAX - 1,
        i128::MAX,
        i128::MIN + 1,
        i128::MIN,
        0x0123_4567_89ab_cdef_fedc_ba98_7654_3210,
        -0x0123_4567_89ab_cdef_fedc_ba98_7654_3210,
        0x4000_0000_0000_0000_0000_0000_0000_0000,
        -0x4000_0000_0000_0000_0000_0000_0000_0000,
    ];
    let mut cases = Vec::with_capacity(vals.len() * vals.len() + 10);
    for &lhs in &vals {
        for &rhs in &vals {
            cases.push((lhs, rhs));
        }
    }
    let edges: [(i128, i128); 10] = [
        (-(1i128 << 64), 1i128 << 63),
        (1i128 << 64, -(1i128 << 63)),
        (1i128 << 64, 1i128 << 63),
        (-(1i128 << 64), -(1i128 << 63)),
        (1i128 << 64, (1i128 << 63) - 1),
        ((1i128 << 64) - 1, 1i128 << 63),
        (-(1i128 << 64), (1i128 << 63) + 1),
        ((1i128 << 64) + 1, -(1i128 << 63)),
        (i128::MIN, 1),
        (i128::MIN, -1),
    ];
    cases.extend_from_slice(&edges);
    cases
}

fn main() {
    let mut u_cases = unsigned_cases();
    let mut i_cases = signed_cases();
    let mut rng = Rng(0xC4AB_1280_2026_1226);
    for _ in 0..2_000 {
        let lhs = rng.next_u128_mixed();
        let rhs = rng.next_u128_mixed();
        u_cases.push((lhs, rhs));
        i_cases.push((lhs as i128, rhs as i128));
    }
    check_u128("u128_mul_ovf_none", u128_mul_ovf_none, &u_cases);
    check_u128("u128_mul_ovf_speed", u128_mul_ovf_speed, &u_cases);
    check_i128("i128_mul_ovf_none", i128_mul_ovf_none, &i_cases);
    check_i128("i128_mul_ovf_speed", i128_mul_ovf_speed, &i_cases);
}
"#;

struct TempDir(PathBuf);

impl TempDir {
    fn create(prefix: &str) -> TempDir {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("{prefix}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("temporary test directory is created");
        TempDir(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn emit_objects(dir: &Path) -> Vec<PathBuf> {
    let mut objects = Vec::with_capacity(CASES.len());
    for (symbol, signed, opt_level, regalloc_checker) in CASES {
        let record = compile_overflow(
            symbol,
            HOST_TRIPLE,
            signed,
            BinaryOp::MulWithOverflow,
            opt_level,
            regalloc_checker,
        )
        .expect("host i128 MulWithOverflow generation succeeds");
        assert_eq!(record.relocations(), &[]);
        let path = dir.join(format!("{symbol}.{OBJ_EXT}"));
        fs::write(&path, object_bytes(&record)).expect("emitted object file is written");
        objects.push(path);
    }
    objects
}

fn link_driver(dir: &Path, objects: &[PathBuf]) -> PathBuf {
    let driver = dir.join("driver.rs");
    let exe = dir.join(format!("driver{}", std::env::consts::EXE_SUFFIX));
    fs::write(&driver, DRIVER_SOURCE).expect("execution driver source is written");
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| OsString::from("rustc"));
    let mut command = Command::new(rustc);
    command
        .arg("--edition")
        .arg("2024")
        .arg(&driver)
        .arg("-o")
        .arg(&exe);
    for object in objects {
        let mut arg = OsString::from("link-arg=");
        arg.push(object);
        command.arg("-C").arg(arg);
    }
    let output = command.output().expect("rustc links the execution driver");
    assert!(
        output.status.success(),
        "rustc link failed ({}):\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    exe
}

fn check_i128_mul_with_overflow_execution() {
    let dir = TempDir::create("crab-i128-mul-ovf");
    let objects = emit_objects(dir.path());
    let exe = link_driver(dir.path(), &objects);
    let output = Command::new(&exe).output().expect("execution driver runs");
    assert!(
        output.status.success(),
        "i128 MulWithOverflow driver failed ({}):\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn i128_mul_with_overflow_matches_overflowing_mul_at_runtime() {
    check_i128_mul_with_overflow_execution();
}
