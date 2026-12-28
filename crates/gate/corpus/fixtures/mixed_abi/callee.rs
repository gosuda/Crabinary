use std::arch::x86_64::{
    __m128, __m128i, _mm_add_epi32, _mm_add_ps, _mm_mul_ps, _mm_set1_epi32, _mm_shuffle_epi32,
    _mm_shuffle_ps,
};

macro_rules! int_probe {
    ($name:ident, $t:ty, $label:literal) => {
        #[inline(never)]
        pub fn $name(a: $t, b: $t) -> $t {
            println!("{} {} {}", $label, a, b);
            (a.wrapping_mul(3) ^ b).wrapping_add(1)
        }
    };
}

int_probe!(u8_probe, u8, "u8");
int_probe!(i8_probe, i8, "i8");
int_probe!(u16_probe, u16, "u16");
int_probe!(i16_probe, i16, "i16");
int_probe!(u32_probe, u32, "u32");
int_probe!(i32_probe, i32, "i32");
int_probe!(u64_probe, u64, "u64");
int_probe!(i64_probe, i64, "i64");
int_probe!(u128_probe, u128, "u128");
int_probe!(i128_probe, i128, "i128");
int_probe!(usize_probe, usize, "usize");
int_probe!(isize_probe, isize, "isize");

#[inline(never)]
pub fn bool_probe(a: bool, b: bool) -> bool {
    println!("bool {} {}", a, b);
    a && !b
}

#[inline(never)]
pub fn f32_probe(a: f32, b: f32) -> f32 {
    println!("f32 {:08x} {:08x}", a.to_bits(), b.to_bits());
    a * 3.0 + b
}

#[inline(never)]
pub fn f64_probe(a: f64, b: f64) -> f64 {
    println!("f64 {:016x} {:016x}", a.to_bits(), b.to_bits());
    a * -2.0 + b
}

pub struct Small {
    pub lo: u32,
    pub hi: i32,
    pub flag: bool,
    pub tag: u8,
}

#[inline(never)]
pub fn small_probe(s: Small, k: u64) -> Small {
    println!("small {} {} {} {} {}", s.lo, s.hi, s.flag, s.tag, k);
    Small {
        lo: s.lo ^ k as u32,
        hi: s.hi.wrapping_mul(3).wrapping_add(s.tag as i32),
        flag: !s.flag,
        tag: s.tag.wrapping_add(7),
    }
}

pub struct Mem {
    pub a: u64,
    pub b: u64,
    pub c: u64,
    pub d: u64,
}

#[inline(never)]
pub fn mem_probe(m: Mem, x: u128) -> Mem {
    println!("mem {} {} {} {} {}", m.a, m.b, m.c, m.d, x);
    Mem {
        a: m.d ^ x as u64,
        b: m.c.wrapping_mul(3),
        c: m.b ^ (x >> 64) as u64,
        d: m.a.wrapping_add(9),
    }
}

pub struct Mixed {
    pub i: i64,
    pub f: f64,
    pub u: u128,
    pub s: u32,
}

#[inline(never)]
pub fn mixed_probe(m: Mixed) -> Mixed {
    println!("mixed {} {:016x} {} {}", m.i, m.f.to_bits(), m.u, m.s);
    Mixed {
        i: m.i.wrapping_mul(5) ^ m.s as i64,
        f: m.f * -2.0 + 1.25,
        u: m.u.rotate_left(17) ^ 0x0123_4567_89ab_cdef_fedc_ba98_7654_3210,
        s: m.s.wrapping_add(11),
    }
}

pub struct VecWrap {
    pub v: __m128i,
    pub n: u64,
}

fn lanes_i(v: __m128i) -> [i32; 4] {
    // SAFETY: `__m128i` and `[i32; 4]` are both 16-byte values, every `i32` bit pattern is valid, the conversion copies a value so no reference, provenance, or lifetime is created, and `[i32; 4]` alignment is no stricter than `__m128i`.
    unsafe { std::mem::transmute(v) }
}

fn print_i_vec(label: &str, v: __m128i) {
    let lanes = lanes_i(v);
    println!(
        "{} {} {} {} {}",
        label, lanes[0], lanes[1], lanes[2], lanes[3]
    );
}

fn lanes_f(v: __m128) -> [f32; 4] {
    // SAFETY: __m128 and [f32; 4] have the same size and bit pattern, and every bit pattern is a valid [f32; 4] here.
    unsafe { std::mem::transmute(v) }
}

fn print_f_vec(label: &str, v: __m128) {
    let lanes = lanes_f(v);
    println!(
        "{} {:08x} {:08x} {:08x} {:08x}",
        label,
        lanes[0].to_bits(),
        lanes[1].to_bits(),
        lanes[2].to_bits(),
        lanes[3].to_bits()
    );
}

#[inline(never)]
pub fn vec_i_probe(a: __m128i, b: __m128i) -> __m128i {
    print_i_vec("veci-a", a);
    print_i_vec("veci-b", b);
    // SAFETY: SSE2 is part of the x86_64 baseline, so these intrinsics are valid for any __m128i values.
    unsafe { _mm_shuffle_epi32::<0b01_00_11_10>(_mm_add_epi32(a, b)) }
}

#[inline(never)]
pub fn vec_f_probe(a: __m128, b: __m128) -> __m128 {
    print_f_vec("vecf-a", a);
    print_f_vec("vecf-b", b);
    // SAFETY: SSE2 is part of the x86_64 baseline, so these intrinsics are valid for any __m128 values.
    unsafe { _mm_add_ps(_mm_mul_ps(a, b), a) }
}

#[inline(never)]
pub fn vec_wrap_probe(w: VecWrap, k: i32) -> VecWrap {
    print_i_vec("vecwrap", w.v);
    println!("vecwrap-n {}", w.n);
    // SAFETY: SSE2 is part of the x86_64 baseline, so this intrinsic is valid for any __m128i value and i32.
    let v = unsafe { _mm_add_epi32(w.v, _mm_set1_epi32(k)) };
    VecWrap {
        v,
        n: w.n ^ 0x9e37_79b9_7f4a_7c15,
    }
}

#[inline(never)]
pub fn mixed_regs_probe(i: i64, f: f64, v: __m128i, w: __m128) -> (u64, f64, __m128i, __m128) {
    println!("mixedregs {} {:016x}", i, f.to_bits());
    print_i_vec("mixedregs-v", v);
    print_f_vec("mixedregs-w", w);
    // SAFETY: SSE2 is part of the x86_64 baseline, so these intrinsics are valid for any __m128i/__m128 values.
    let (v2, w2) = unsafe {
        (
            _mm_shuffle_epi32::<0b00_11_10_01>(v),
            _mm_shuffle_ps::<0b01_00_11_10>(w, w),
        )
    };
    (i as u64 ^ 0xa5a5_5a5a_c3c3_3c3c, f * 3.0 - 1.0, v2, w2)
}
