//! Compile one driver with the pinned compiler and one explicitly linked library.
#![forbid(unsafe_code)]

use std::hint::black_box;

#[cfg(strsim)]
fn main() {
    let mut sum = 0_usize;
    for _ in 0..55_000 {
        sum += strsim::levenshtein(black_box("incremental-compile"), black_box("incremental-cache"));
    }
    println!("{sum}");
}

#[cfg(oorandom)]
fn main() {
    let mut rng = oorandom::Rand32::new(black_box(123_456_789));
    let mut sum = 0_u64;
    for _ in 0..23_000_000 {
        sum += u64::from(rng.rand_u32());
    }
    println!("{sum}");
}

#[cfg(unicode_ident)]
fn main() {
    let mut sum = 0_usize;
    for _ in 0..1_000_000 {
        for ch in black_box("α_β13λЗδ🦀").chars() {
            sum += usize::from(unicode_ident::is_xid_start(ch));
            sum += 2 * usize::from(unicode_ident::is_xid_continue(ch));
        }
    }
    println!("{sum}");
}

#[cfg(unicode_width)]
fn main() {
    use unicode_width::UnicodeWidthStr;

    let mut sum = 0_usize;
    for _ in 0..620_000 {
        let text = black_box("rust αβ\u{301} ᄀ 🦀");
        sum += text.width() + text.width_cjk();
    }
    println!("{sum}");
}

#[cfg(utf8parse)]
fn main() {
    struct Checksum(u64);

    impl utf8parse::Receiver for Checksum {
        fn codepoint(&mut self, ch: char) {
            self.0 += u64::from(ch);
        }

        fn invalid_sequence(&mut self) {
            self.0 += 1;
        }
    }

    let mut sum = Checksum(0);
    for _ in 0..550_000 {
        let mut parser = utf8parse::Parser::new();
        for byte in black_box("Rust αβ 🦀").bytes() {
            parser.advance(&mut sum, byte);
        }
        parser.advance(&mut sum, 0xff);
    }
    println!("{}", sum.0);
}

#[cfg(fastrand)]
fn main() {
    let mut rng = fastrand::Rng::with_seed(black_box(123_456_789));
    let mut sum = 0_u64;
    for _ in 0..15_000_000 {
        let snapshot = rng.clone();
        sum = sum.wrapping_add(snapshot.get_seed() ^ rng.u64(..));
    }
    println!("{sum}");
}

#[cfg(shlex)]
fn main() {
    let mut sum = 0_usize;
    for _ in 0..170_000 {
        let args = shlex::split(black_box("cc -O2 -o 'test app' src/main.c")).expect("valid words");
        sum += args.iter().map(String::len).sum::<usize>();
    }
    println!("{sum}");
}

#[cfg(libm_kernels)]
fn main() {
    let mut sum = 0.0_f64;
    for i in 0..2_000_000 {
        let x = black_box(f64::from(i % 750 + 1) * 0.001);
        sum += libm_kernels::sin(x) + libm_kernels::cos(x);
        sum += f64::from(libm_kernels::sinf(x) + libm_kernels::cosf(x) + libm_kernels::tanf(x));
    }
    println!("{}", sum.to_bits());
}

#[cfg(fnv_calls)]
fn main() {
    let mut sum = 0_u64;
    for i in 0..1_000_000_u64 {
        let key = fnv_calls::hash(black_box(&i.to_le_bytes()));
        sum = sum.wrapping_add(fnv_calls::append(key, black_box(b"incremental-build")));
    }
    println!("{sum}");
}
