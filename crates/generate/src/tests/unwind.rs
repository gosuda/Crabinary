use gimli::{BaseAddresses, CieOrFde, EhFrame, LittleEndian, UnwindSection};
use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{
    Body, BodyKind, Code, Linkage, Symbol, SymbolId, SymbolKind, TargetDescriptor, Visibility,
};
use instance::key::{OptLevel, Options};
use instance::layout::{Fields, Layout, LayoutId, LayoutTable, Repr, Scalar, Variants};
use instance::mir::{Block, BlockId, Operand};
use instance::record::RawInstance;
use instance::terminator::{Callee, Terminator, TerminatorKind, UnwindAction};
use instance::verify::verify;
use object::read::{ObjectSection, SectionFlags};
use object::{Object, elf};
use receipt::capability::Capability;
use receipt::digest::Digest;
use receipt::keys::Pin;

use super::{
    AARCH64_ANDROID, AARCH64_LINUX, LOC, U32, X86_64_ANDROID, X86_64_LINUX, block, cpu_for_triple,
    layout, object_bytes, place,
};
use crate::{CodeRecord, SectionKind, generate};

const FN_PTR: LayoutId = LayoutId(1);
const BOOL_TY: LayoutId = LayoutId(2);

const NON_LINUX_X86_TRIPLES: [&str; 7] = [
    AARCH64_LINUX,
    X86_64_ANDROID,
    AARCH64_ANDROID,
    "x86_64-apple-darwin",
    "aarch64-apple-darwin",
    "x86_64-pc-windows-msvc",
    "aarch64-pc-windows-msvc",
];

fn checked_options() -> Options {
    Options {
        debug_lines: false,
        enable_verifier: true,
        opt_level: OptLevel::Speed,
        regalloc_checker: true,
    }
}

fn scalar_layout(size: u64, align: u64, scalar: Scalar) -> Layout {
    Layout {
        size,
        align,
        repr: Repr::Scalar(scalar),
        fields: Fields::Primitive,
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee: None,
    }
}

fn direct_arg(layout_id: LayoutId, ext: Extension) -> ArgAbi {
    ArgAbi {
        layout: layout_id,
        mode: PassMode::Direct(ext),
    }
}

fn rust_abi(args: Vec<ArgAbi>, ret: ArgAbi, can_unwind: bool) -> AbiRecord {
    let fixed_count = u32::try_from(args.len()).expect("arg count fits u32");
    AbiRecord {
        convention: Convention::Rust,
        args,
        ret,
        variadic: false,
        fixed_count,
        can_unwind,
    }
}

fn unit_layouts() -> LayoutTable {
    let u8_scalar = Scalar::Int {
        bits: 8,
        signed: false,
    };
    LayoutTable(vec![
        layout(),
        scalar_layout(8, 8, Scalar::Pointer),
        scalar_layout(1, 1, u8_scalar),
    ])
}

fn build_instance(
    triple: &str,
    symbol: &str,
    (code, abis, symbols): (Code, Vec<AbiRecord>, Vec<&str>),
) -> Result<CodeRecord, Capability> {
    let symbol_records = symbols
        .into_iter()
        .map(|name| Symbol {
            name: name.to_owned(),
            kind: SymbolKind::Function,
            weak: false,
        })
        .collect();
    let body = Body {
        kind: BodyKind::Function(code),
        symbol: symbol.to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Default,
        section: None,
        layouts: unit_layouts(),
        constants: Vec::new(),
        allocations: Vec::new(),
        symbols: symbol_records,
        comp_dir: "/workspace".to_owned(),
        files: vec!["src/lib.rs".to_owned()],
        target: TargetDescriptor {
            triple: triple.to_owned(),
            cpu: cpu_for_triple(triple).to_owned(),
            features: Vec::new(),
            pic: true,
        },
    };
    let pin = Pin::new(Digest::of(b"crab generate unwind unit test"));
    let raw = RawInstance {
        pin,
        body,
        abis: AbiRecords(abis),
    };
    let (verified, abis) = verify(raw, &pin).expect("the unwind instance verifies");
    generate(verified, abis, checked_options())
}

fn cleanup_block(kind: TerminatorKind) -> Block {
    Block {
        statements: Vec::new(),
        terminator: Terminator { loc: LOC, kind },
        cleanup: true,
    }
}

fn direct_call(sym: u32, abi: u32, dst: u32, target: u32, unwind: UnwindAction) -> TerminatorKind {
    TerminatorKind::Call {
        callee: Callee::Direct {
            symbol: SymbolId(sym),
            abi: AbiId(abi),
        },
        args: Vec::new(),
        destination: place(dst),
        target: Some(BlockId(target)),
        unwind,
    }
}

fn direct_cleanup_code() -> (Code, Vec<AbiRecord>, Vec<&'static str>) {
    let u32_ret = direct_arg(U32, Extension::None);
    let call_bb = block(direct_call(0, 1, 0, 1, UnwindAction::Cleanup(BlockId(2))));
    let drop_bb = cleanup_block(direct_call(
        1,
        2,
        1,
        3,
        UnwindAction::Terminate(SymbolId(2)),
    ));
    let code = Code {
        abi: AbiId(0),
        locals: vec![U32, U32],
        arg_count: 0,
        blocks: vec![
            call_bb,
            block(TerminatorKind::Return),
            drop_bb,
            cleanup_block(TerminatorKind::Resume),
        ],
    };
    let abis = vec![
        rust_abi(Vec::new(), u32_ret.clone(), true),
        rust_abi(Vec::new(), u32_ret.clone(), true),
        rust_abi(Vec::new(), u32_ret, true),
    ];
    (
        code,
        abis,
        vec!["may_panic", "drop_guard", "panic_in_cleanup"],
    )
}

fn indirect_terminate_code() -> (Code, Vec<AbiRecord>, Vec<&'static str>) {
    let u32_ret = direct_arg(U32, Extension::None);
    let outer = AbiRecord {
        convention: Convention::C,
        args: vec![direct_arg(FN_PTR, Extension::None)],
        ret: u32_ret.clone(),
        variadic: false,
        fixed_count: 1,
        can_unwind: false,
    };
    let call_bb = block(TerminatorKind::Call {
        callee: Callee::Indirect {
            pointer: Operand::Copy(place(1)),
            abi: AbiId(1),
        },
        args: Vec::new(),
        destination: place(0),
        target: Some(BlockId(1)),
        unwind: UnwindAction::Terminate(SymbolId(0)),
    });
    let code = Code {
        abi: AbiId(0),
        locals: vec![U32, FN_PTR],
        arg_count: 1,
        blocks: vec![call_bb, block(TerminatorKind::Return)],
    };
    (
        code,
        vec![outer, rust_abi(Vec::new(), u32_ret, true)],
        vec!["panic_cannot_unwind"],
    )
}

fn continue_passthrough_code() -> (Code, Vec<AbiRecord>, Vec<&'static str>) {
    let u32_ret = direct_arg(U32, Extension::None);
    let call_bb = block(direct_call(0, 1, 0, 1, UnwindAction::Continue));
    let code = Code {
        abi: AbiId(0),
        locals: vec![U32],
        arg_count: 0,
        blocks: vec![call_bb, block(TerminatorKind::Return)],
    };
    let abis = vec![
        rust_abi(Vec::new(), u32_ret.clone(), true),
        rust_abi(Vec::new(), u32_ret, true),
    ];
    (code, abis, vec!["may_panic"])
}

fn catch_unwind_intrinsic_code() -> (Code, Vec<AbiRecord>, Vec<&'static str>) {
    let ptr = direct_arg(FN_PTR, Extension::None);
    let call_bb = block(TerminatorKind::Call {
        callee: Callee::Intrinsic {
            name: "catch_unwind".to_owned(),
            type_args: Vec::new(),
            const_args: Vec::new(),
        },
        args: vec![
            Operand::Copy(place(1)),
            Operand::Copy(place(2)),
            Operand::Copy(place(3)),
        ],
        destination: place(0),
        target: Some(BlockId(1)),
        unwind: UnwindAction::Unreachable,
    });
    let code = Code {
        abi: AbiId(0),
        locals: vec![BOOL_TY, FN_PTR, FN_PTR, FN_PTR],
        arg_count: 3,
        blocks: vec![call_bb, block(TerminatorKind::Return)],
    };
    let abis = vec![rust_abi(
        vec![ptr.clone(), ptr.clone(), ptr],
        direct_arg(BOOL_TY, Extension::Zero),
        false,
    )];
    (code, abis, Vec::new())
}

fn count_decoded_fdes(bytes: &[u8]) -> (usize, usize) {
    let parsed = object::File::parse(bytes).expect("emitted ELF object parses");
    let eh_sec = parsed
        .section_by_name(".eh_frame")
        .expect("object carries .eh_frame");
    assert_eq!(
        eh_sec.flags(),
        SectionFlags::Elf {
            sh_type: elf::SHT_X86_64_UNWIND,
            sh_flags: elf::SHF_ALLOC,
        }
    );
    let eh_frame = EhFrame::new(eh_sec.data().expect(".eh_frame data reads"), LittleEndian);
    let bases = BaseAddresses::default().set_eh_frame(0);
    let mut entries = eh_frame.entries(&bases);
    let (mut cies, mut fdes) = (0, 0);
    while let Some(entry) = entries.next().expect("eh_frame entry decodes") {
        match entry {
            CieOrFde::Cie(_) => cies += 1,
            CieOrFde::Fde(partial) => {
                let fde = partial
                    .parse(|_, bases, off| eh_frame.cie_from_offset(bases, off))
                    .expect("FDE resolves CIE");
                assert!(fde.len() > 0);
                fdes += 1;
            }
        }
    }
    (cies, fdes)
}

fn check_pure_nounwind_function_omits_eh_frame_and_lsda() {
    let rec = super::record(X86_64_LINUX).expect("nounwind function lowers");
    assert!(
        !rec.sections()
            .iter()
            .any(|sec| sec.kind == SectionKind::Unwind)
    );
    assert!(
        !rec.sections()
            .iter()
            .any(|sec| sec.name == ".gcc_except_table")
    );
}

fn check_continue_passthrough_emits_eh_frame_without_lsda() {
    let rec = build_instance(X86_64_LINUX, "passthrough", continue_passthrough_code())
        .expect("Continue pass-through lowers");
    assert!(rec.sections().iter().any(|sec| sec.name == ".eh_frame"));
    assert!(
        !rec.sections()
            .iter()
            .any(|sec| sec.name == ".gcc_except_table")
    );
    assert_eq!(count_decoded_fdes(&object_bytes(&rec)), (1, 1));
}

fn check_cleanup_and_resume_emit_eh_frame_lsda_and_personality() {
    let rec = build_instance(X86_64_LINUX, "with_cleanup", direct_cleanup_code())
        .expect("cleanup + terminate + resume lowers");
    let lsda = rec
        .sections()
        .iter()
        .find(|sec| sec.name == ".gcc_except_table")
        .expect("LSDA section exists");
    assert_eq!(
        (lsda.bytes[0], lsda.bytes[1], lsda.bytes.len() % 4),
        (0xff, 0x9b, 0)
    );
    assert!(
        rec.symbols()
            .iter()
            .any(|sym| sym.name == "rust_eh_personality")
    );
    assert!(rec.symbols().iter().any(|sym| sym.name == "_Unwind_Resume"));
    assert_eq!(count_decoded_fdes(&object_bytes(&rec)), (1, 1));
}

fn check_catch_unwind_intrinsic_and_merge_emit_valid_unwind_tables() {
    let r0 = build_instance(X86_64_LINUX, "rust_try_shim", catch_unwind_intrinsic_code())
        .expect("catch_unwind lowers");
    let r1 =
        build_instance(X86_64_LINUX, "first_unwind", direct_cleanup_code()).expect("first lowers");
    let r2 = build_instance(X86_64_LINUX, "second_boundary", indirect_terminate_code())
        .expect("second lowers");
    let merged = CodeRecord::merge(&[r0, r1, r2]).expect("unwinding records merge");
    let pers = merged
        .symbols()
        .iter()
        .filter(|s| s.name == "rust_eh_personality")
        .count();
    assert_eq!(pers, 1);
    assert_eq!(count_decoded_fdes(&object_bytes(&merged)), (3, 3));
}

fn check_non_linux_x86_64_targets_refuse_unwind_capability() {
    for triple in NON_LINUX_X86_TRIPLES {
        for (name, spec) in [
            ("cleanup", direct_cleanup_code()),
            ("continue", continue_passthrough_code()),
            ("terminate", indirect_terminate_code()),
            ("catch_unwind", catch_unwind_intrinsic_code()),
        ] {
            let err = build_instance(triple, name, spec)
                .expect_err("non-Linux-x86-64 unwind must refuse capability");
            assert_eq!(err.name(), "unwind", "{triple}:{name}");
        }
    }
}

#[test]
fn pure_nounwind_function_omits_eh_frame_and_lsda() {
    check_pure_nounwind_function_omits_eh_frame_and_lsda();
}

#[test]
fn continue_passthrough_emits_eh_frame_without_lsda() {
    check_continue_passthrough_emits_eh_frame_without_lsda();
}

#[test]
fn cleanup_and_resume_emit_eh_frame_lsda_and_personality() {
    check_cleanup_and_resume_emit_eh_frame_lsda_and_personality();
}

#[test]
fn catch_unwind_intrinsic_and_merge_emit_valid_unwind_tables() {
    check_catch_unwind_intrinsic_and_merge_emit_valid_unwind_tables();
}

#[test]
fn non_linux_x86_64_targets_refuse_unwind_capability() {
    check_non_linux_x86_64_targets_refuse_unwind_capability();
}
