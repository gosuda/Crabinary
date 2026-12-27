use abi_callee::{Mem, Mixed, Small, VecWrap};
use std::arch::x86_64::{__m128, __m128i, _mm_set_epi32, _mm_set_ps};

fn vec_i(lanes: [i32; 4]) -> __m128i {
    // SAFETY: SSE2 is part of the x86_64 baseline, so this intrinsic is valid for any i32 lanes.
    unsafe { _mm_set_epi32(lanes[3], lanes[2], lanes[1], lanes[0]) }
}

fn vec_f(lanes: [f32; 4]) -> __m128 {
    // SAFETY: SSE2 is part of the x86_64 baseline, so this intrinsic is valid for any f32 lanes.
    unsafe { _mm_set_ps(lanes[3], lanes[2], lanes[1], lanes[0]) }
}

fn lanes_i(v: __m128i) -> [i32; 4] {
    // SAFETY: `__m128i` and `[i32; 4]` are both 16-byte values, every `i32` bit pattern is valid, the conversion copies a value so no reference, provenance, or lifetime is created, and `[i32; 4]` alignment is no stricter than `__m128i`.
    unsafe { std::mem::transmute(v) }
}

fn show_i(label: &str, v: __m128i) {
    let lanes = lanes_i(v);
    println!(
        "{} {} {} {} {}",
        label, lanes[0], lanes[1], lanes[2], lanes[3]
    );
}

fn show_f(label: &str, v: __m128) {
    // SAFETY: __m128 and [f32; 4] have the same size and bit pattern, and every bit pattern is a valid [f32; 4] here.
    let lanes: [f32; 4] = unsafe { std::mem::transmute(v) };
    println!(
        "{} {:08x} {:08x} {:08x} {:08x}",
        label,
        lanes[0].to_bits(),
        lanes[1].to_bits(),
        lanes[2].to_bits(),
        lanes[3].to_bits()
    );
}

fn show_small(label: &str, s: &Small) {
    println!("{} {} {} {} {}", label, s.lo, s.hi, s.flag, s.tag);
}

fn show_mem(label: &str, m: &Mem) {
    println!("{} {} {} {} {}", label, m.a, m.b, m.c, m.d);
}

fn main() {
    println!("ret-u8 {}", abi_callee::u8_probe(165, 60));
    println!("ret-i8 {}", abi_callee::i8_probe(-100, 42));
    println!("ret-u16 {}", abi_callee::u16_probe(0xbeef, 0x1234));
    println!("ret-i16 {}", abi_callee::i16_probe(-30000, 12345));
    println!(
        "ret-u32 {}",
        abi_callee::u32_probe(0xdead_beef, 0x1234_5678)
    );
    println!("ret-i32 {}", abi_callee::i32_probe(-123456789, 987654321));
    println!(
        "ret-u64 {}",
        abi_callee::u64_probe(0xdead_beef_cafe_f00d, 0x0123_4567_89ab_cdef)
    );
    println!(
        "ret-i64 {}",
        abi_callee::i64_probe(-1234567890123456789, 987654321098765432)
    );
    println!(
        "ret-u128 {}",
        abi_callee::u128_probe(
            0xfedc_ba98_7654_3210_89ab_cdef_0123_4567,
            0x0123_4567_89ab_cdef_fedc_ba98_7654_3210
        )
    );
    println!(
        "ret-i128 {}",
        abi_callee::i128_probe(
            -0x1234_5678_9abc_def0_fedc_ba98_7654_3210i128,
            0x0fed_cba9_8765_4321_0123_4567_89ab_cdefi128
        )
    );
    println!(
        "ret-usize {}",
        abi_callee::usize_probe(0xdead_beef_cafe_f00d, 0x0123_4567_89ab_cdef)
    );
    println!(
        "ret-isize {}",
        abi_callee::isize_probe(-1311768467463790320, 1122334455667788991)
    );

    println!("ret-bool-tt {}", abi_callee::bool_probe(true, true));
    println!("ret-bool-tf {}", abi_callee::bool_probe(true, false));
    println!("ret-bool-ft {}", abi_callee::bool_probe(false, true));
    println!("ret-bool-ff {}", abi_callee::bool_probe(false, false));

    println!(
        "ret-f32 {:08x}",
        abi_callee::f32_probe(-1.5, 2.25).to_bits()
    );
    println!(
        "ret-f64 {:016x}",
        abi_callee::f64_probe(-12345.625, 9876.5).to_bits()
    );

    let small = abi_callee::small_probe(
        Small {
            lo: 0xdead_beef,
            hi: -123456,
            flag: true,
            tag: 0xa5,
        },
        0x0123_4567_89ab_cdef,
    );
    show_small("ret-small", &small);

    let mem = abi_callee::mem_probe(
        Mem {
            a: 0x1111_2222_3333_4444,
            b: 0x5555_6666_7777_8888,
            c: 0x9999_aaaa_bbbb_cccc,
            d: 0xdddd_eeee_ffff_0001,
        },
        0xfedc_ba98_7654_3210_0123_4567_89ab_cdef,
    );
    show_mem("ret-mem", &mem);

    let mixed = abi_callee::mixed_probe(Mixed {
        i: -987654321012345678,
        f: -6789.25,
        u: 0xfedc_ba98_7654_3210_0123_4567_89ab_cdef,
        s: 0xdead_beef,
    });
    println!(
        "ret-mixed {} {:016x} {} {}",
        mixed.i,
        mixed.f.to_bits(),
        mixed.u,
        mixed.s
    );

    let vi = abi_callee::vec_i_probe(vec_i([1000, -2000, 3000, -4000]), vec_i([7, 70, 700, 7000]));
    show_i("ret-veci", vi);

    let vf = abi_callee::vec_f_probe(
        vec_f([1.5, -2.25, 3.125, -4.5]),
        vec_f([10.0, 0.5, -0.25, 2.0]),
    );
    show_f("ret-vecf", vf);

    let wrapped = abi_callee::vec_wrap_probe(
        VecWrap {
            v: vec_i([11, -22, 33, -44]),
            n: 0xa5a5_5a5a_c3c3_3c3c,
        },
        -12345,
    );
    show_i("ret-vecwrap", wrapped.v);
    println!("ret-vecwrap-n {}", wrapped.n);

    let (i, f, v, w) = abi_callee::mixed_regs_probe(
        -1234567890123456789,
        987.25,
        vec_i([101, -202, 303, -404]),
        vec_f([5.5, -6.25, 7.75, -8.125]),
    );
    println!("ret-mixedregs {} {:016x}", i, f.to_bits());
    show_i("ret-mixedregs-v", v);
    show_f("ret-mixedregs-w", w);
}
