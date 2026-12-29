use super::*;

fn expect_packed_refusal(source: &str) {
    let projected = compile_and_project(source, &["-Cpanic=abort"]);
    let error = projected.expect_err("packed unsized ADT projection is refused");
    let detail = format!("{error:?}");
    assert!(
        detail.contains("packed unsized ADT has no B5 representation"),
        "unexpected projection error: {detail}"
    );
}

fn expect_projection(source: &str) {
    let projected = compile_and_project(source, &["-Cpanic=abort"]).expect("projection succeeds");
    assert!(!projected.is_empty(), "projection yields at least one item");
    verify_all(projected);
}

pub(super) fn check_packed_dst_projection_is_refused() {
    expect_packed_refusal(
        r"
        #[repr(C, packed)]
        pub struct Packed {
            pub head: u8,
            pub tail: [u16],
        }
        pub fn head(p: &Packed) -> u8 {
            p.head
        }
        pub fn size(p: &Packed) -> usize { std::mem::size_of_val(p) }
        ",
    );
    expect_packed_refusal(
        r"
        #[repr(C, packed)]
        pub struct Packed {
            pub head: u8,
            pub tail: [u16],
        }
        pub struct Outer {
            pub inner: Packed,
        }
        pub fn head(o: &Outer) -> u8 {
            o.inner.head
        }
        pub fn size(o: &Outer) -> usize { std::mem::size_of_val(o) }
        ",
    );
    expect_packed_refusal(
        r"
        #[repr(C, packed)]
        pub struct PackedDyn {
            pub head: u8,
            pub tail: std::mem::ManuallyDrop<dyn std::fmt::Debug>,
        }
        pub fn head(p: &PackedDyn) -> u8 {
            p.head
        }
        pub fn size(p: &PackedDyn) -> usize { std::mem::size_of_val(p) }
        ",
    );
    expect_projection(
        r"
        #[repr(C)]
        pub struct Unpacked {
            pub head: u8,
            pub tail: [u16],
        }
        pub fn head(p: &Unpacked) -> u8 {
            p.head
        }
        pub fn size(p: &Unpacked) -> usize { std::mem::size_of_val(p) }
        ",
    );
    expect_projection(
        r"
        #[repr(C)]
        pub struct UnpackedDyn {
            pub head: u8,
            pub tail: dyn std::fmt::Debug,
        }
        pub fn head(p: &UnpackedDyn) -> u8 {
            p.head
        }
        pub fn size(p: &UnpackedDyn) -> usize { std::mem::size_of_val(p) }
        ",
    );
    expect_projection(
        r"
        #[repr(C, packed)]
        pub struct SizedPacked {
            pub head: u8,
            pub tail: [u16; 3],
        }
        pub fn tail(p: &SizedPacked) -> u16 {
            p.tail[1]
        }
        ",
    );
}
