//! The seeded generated-program corpus, generator version 1 (S1 task 17).

use std::path::{Path, PathBuf};

use receipt::capability::{Capability, Owner};
use receipt::digest::Digest;

use crate::failure::{Failure, read};
use crate::manifest::Case;

#[cfg(test)]
mod tests;

pub(crate) const VERSION: u64 = 1;
const SEEDS: &str = "generated/seeds.txt";
const CORE: &str = "core";
const UNWIND: &str = "unwind";
const MASKS: [(&str, u32); 2] = [("@32@", 32), ("@64@", 64)];

pub(crate) const COMMON: &str = "struct D(u32);impl Drop for D{fn drop(&mut self){println!(\"drop {}\",self.0);}}fn main(){let a=@32@u32;let b=@32@u32;let c=@64@u64;println!(\"{} {} {}\",a.wrapping_add(b),a.wrapping_mul(b),c.rotate_left(a&63));println!(\"{}\",((a as f64+1.0)/(b as f64+1.0)).to_bits());std::panic::set_hook(Box::new(|info|{if let Some(p)=info.location(){println!(\"panic-location\\t{}\\t{}\\t{}\",p.file(),p.line(),p.column());}}));let e=std::panic::catch_unwind(||{let _a=D(a);let _b=D(b);panic!(\"caught\")}).unwrap_err();println!(\"{}\",e.downcast_ref::<&str>().unwrap());probe();}";

/// The probe labels and templates, in selection order.
pub(crate) const PROBES: [(&str, &str); 8] = [
    (
        "abi-i128",
        "#[inline(never)]fn wide(x:u128,y:u128)->u128{x.wrapping_mul(y).rotate_left(17)}fn probe(){println!(\"{}\",wide((@64@u64 as u128)<<64|@64@u64 as u128,@64@u64 as u128));}",
    ),
    (
        "coroutines",
        "fn probe(){let mut f=Box::pin(async{std::future::ready(@32@u32).await.wrapping_add(@32@u32)});let mut c=std::task::Context::from_waker(std::task::Waker::noop());println!(\"{:?}\",std::future::Future::poll(f.as_mut(),&mut c));}",
    ),
    (
        "tls",
        "std::thread_local!{static T:std::cell::Cell<u32>=const{std::cell::Cell::new(0)};}fn probe(){T.with(|t|{t.set(@32@u32);println!(\"{}\",t.get());});}",
    ),
    (
        "atomics",
        "fn probe(){use std::sync::atomic::{AtomicU64,Ordering};let a=AtomicU64::new(@64@u64);println!(\"{} {}\",a.fetch_add(@64@u64,Ordering::SeqCst),a.load(Ordering::SeqCst));}",
    ),
    (
        "c-variadic",
        "fn probe(){unsafe extern \"C\"{fn snprintf(p:*mut i8,n:usize,f:*const i8,...)->i32;}let mut b=[0i8;32];let n=unsafe{snprintf(b.as_mut_ptr(),b.len(),c\"%u\".as_ptr(),@32@u32)};println!(\"{} {:?}\",n,&b[..n as usize]);}",
    ),
    (
        "arch-sse2",
        "fn probe(){let a=unsafe{std::arch::x86_64::_mm_set1_epi32(@32@u32 as i32)};let b=unsafe{std::arch::x86_64::_mm_add_epi32(a,a)};println!(\"{}\",unsafe{std::arch::x86_64::_mm_cvtsi128_si32(b)});}",
    ),
    (
        "arch-sse4.1",
        "fn probe(){let a=unsafe{std::arch::x86_64::_mm_set1_epi32(@32@u32 as i32)};let b=unsafe{std::arch::x86_64::_mm_set1_epi32(@32@u32 as i32)};println!(\"{}\",unsafe{std::arch::x86_64::_mm_cvtsi128_si32(std::arch::x86_64::_mm_max_epi32(a,b))});}",
    ),
    (
        "arch-ssse3",
        "fn probe(){let a=unsafe{std::arch::x86_64::_mm_set1_epi32(@32@u32 as i32)};let b=unsafe{std::arch::x86_64::_mm_abs_epi32(a)};println!(\"{}\",unsafe{std::arch::x86_64::_mm_cvtsi128_si32(b)});}",
    ),
];

const PROBE_COUNT: u64 = PROBES.len() as u64;

/// `SplitMix64` over an unsigned 64-bit state.
pub(crate) struct SplitMix(u64);

impl SplitMix {
    pub(crate) fn new(seed: u64) -> SplitMix {
        SplitMix(seed)
    }

    pub(crate) fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

/// The sorted distinct seeds of `crates/gate/corpus/generated/seeds.txt`.
pub(crate) fn seeds(directory: &Path) -> Result<Vec<u64>, Failure> {
    let path = directory.join(SEEDS);
    let text = String::from_utf8(read(&path)?).map_err(|error| Failure::at(&path, error))?;
    let mut seeds = Vec::new();
    for line in text.lines().filter(|line| !line.is_empty()) {
        let seed = line
            .parse::<u64>()
            .map_err(|_| Failure::at(&path, format!("seed {line} is not a decimal number")))?;
        seeds.push(seed);
    }
    seeds.sort_unstable();
    seeds.dedup();
    Ok(seeds)
}

/// The probe that seed `seed` selects.
pub(crate) fn probe(seed: u64) -> &'static (&'static str, &'static str) {
    &PROBES[(seed % PROBE_COUNT) as usize]
}

fn slot(text: &str) -> Option<(usize, usize, u32)> {
    MASKS
        .iter()
        .filter_map(|&(mask, bits)| text.find(mask).map(|at| (at, mask.len(), bits)))
        .min()
}

/// Draws once per operand slot in source order and writes the low bits of the
/// declared width as an unsigned decimal literal.
fn render(parts: &[&str], seed: u64) -> String {
    let mut mix = SplitMix::new(seed);
    let mut rest = parts.concat();
    let mut out = String::new();
    while let Some((at, len, bits)) = slot(&rest) {
        let draw = mix.next();
        let mask = u64::MAX >> (64 - bits);
        out.push_str(&rest[..at]);
        out.push_str(&(draw & mask).to_string());
        rest = rest[at + len..].to_owned();
    }
    out.push_str(&rest);
    out
}

/// The complete program text of seed `seed`.
pub(crate) fn source(seed: u64) -> String {
    render(&[COMMON, "\n", probe(seed).1, "\n"], seed)
}

/// The manifest id of the program of seed `seed`.
pub(crate) fn id(seed: u64) -> String {
    format!("generated/{seed}.rs")
}

fn capability(name: &str) -> Result<Capability, Failure> {
    Capability::new(Owner::Generate, name).map_err(|error| Failure::tool(error.to_string()))
}

/// The distinct labels of the program of seed `seed`, sorted by name bytes.
pub(crate) fn capabilities(seed: u64) -> Result<Vec<Capability>, Failure> {
    let mut labels = vec![
        capability(CORE)?,
        capability(UNWIND)?,
        capability(probe(seed).0)?,
    ];
    labels.sort_unstable();
    labels.dedup();
    Ok(labels)
}

/// The manifest case of the program of seed `seed`.
pub(crate) fn case(seed: u64) -> Result<Case, Failure> {
    Ok(Case {
        id: id(seed),
        kind: crate::manifest::Kind::Generated,
        path: id(seed),
        digest: Digest::of(source(seed).as_bytes()),
        capabilities: capabilities(seed)?,
        exclusion: None,
        lock: None,
        lock_digest: None,
        directives_digest: None,
    })
}

/// Writes one program per seed below `directory` and returns their cases.
pub(crate) fn write_programs(directory: &Path) -> Result<Vec<Case>, Failure> {
    let mut cases = Vec::new();
    for seed in seeds(directory)? {
        let path: PathBuf = directory.join(id(seed));
        std::fs::create_dir_all(path.parent().unwrap_or(Path::new("/")))
            .and_then(|()| std::fs::write(&path, source(seed)))
            .map_err(|error| Failure::at(&path, error))?;
        cases.push(case(seed)?);
    }
    Ok(cases)
}
