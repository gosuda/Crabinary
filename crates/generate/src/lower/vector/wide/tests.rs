//! Narrow vector code linked into a Rust host and run.

use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::process::Command;

use cranelift_codegen::Context;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::{AbiParam, InstBuilder, Value, types};
use cranelift_codegen::isa::{self, TargetFrontendConfig};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use instance::abi::AbiId;
use instance::body::{self, Body, BodyKind, Code, TargetDescriptor, Visibility};
use instance::layout::LayoutTable;

use super::super::Lanewise;
use super::{Lowered, Lowerer, Registers, Val, read_lane, reinterpret, unsupported, write_lane};
use crate::abi::Passing;
use crate::lower::{function::FunctionExtras, unit};
use crate::record::ObjectFormat;

mod bytes;
mod shifts;
mod volatile;

const SYMBOL: &str = "gen_narrow";

/// One generated `extern "C"` function over `u64` and the host that checks it.
struct Case {
    name: &'static str,
    params: usize,
    build: fn(FunctionBuilder<'_>, TargetFrontendConfig) -> Lowered<()>,
    host: &'static str,
}

const COPY_HOST: &str = r#"
unsafe extern "C" {
    safe fn gen_narrow(x: u64) -> u64;
}

fn main() {
    for x in [0, u64::MAX, 0x8877_6655_4433_2211, 0x0102_0304_0506_0708] {
        let expected = (x & !0x00ff_0000) | ((x >> 56) << 16);
        assert_eq!(gen_narrow(x), expected, "x = {x:#x}");
    }
}
"#;

const SELECT_HOST: &str = r#"
unsafe extern "C" {
    safe fn gen_narrow(x: u64, y: u64, mask: u64) -> u64;
}

fn main() {
    let values = [0, u64::MAX, 0x8877_6655_4433_2211, 0x0ff0_55aa_00ff_1234];
    for x in values {
        for y in values {
            for mask in values {
                let expected = (mask & (x & y)) | (!mask & (x | y));
                assert_eq!(gen_narrow(x, y, mask), expected, "{x:#x} {y:#x} {mask:#x}");
            }
        }
    }
}
"#;

const SPLAT_HOST: &str = r#"
unsafe extern "C" {
    safe fn gen_narrow(x: u64) -> u64;
}

fn main() {
    for x in [0, 1, 0x7f, 0x80, 0xff, 0x1234, u64::MAX] {
        let expected = u64::from_le_bytes([x.to_le_bytes()[0]; 8]);
        assert_eq!(gen_narrow(x), expected, "x = {x:#x}");
    }
}
"#;

const COPY: Case = Case {
    name: "narrow-copy",
    params: 1,
    build: copy_top_lane,
    host: COPY_HOST,
};

const SELECT: Case = Case {
    name: "narrow-select",
    params: 3,
    build: select_and_or,
    host: SELECT_HOST,
};

const SPLAT: Case = Case {
    name: "narrow-splat",
    params: 1,
    build: splat_byte,
    host: SPLAT_HOST,
};

fn entry(builder: &mut FunctionBuilder<'_>) -> Vec<Value> {
    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    builder.seal_block(entry);
    builder.block_params(entry).to_vec()
}

/// Reads lane 7 of `x` as `i8x8` and writes it to lane 2.
fn copy_top_lane(mut builder: FunctionBuilder<'_>, config: TargetFrontendConfig) -> Lowered<()> {
    let argument = entry(&mut builder)[0];
    let vector = reinterpret(&mut builder, argument, types::I8X8);
    let lane = read_lane(&mut builder, vector, 7)?;
    let updated = write_lane(&mut builder, vector, lane, 2)?;
    let result = reinterpret(&mut builder, updated, types::I64);
    builder.ins().return_(&[result]);
    builder.finalize(config);
    Ok(())
}

/// A function body with no tables, enough to lower vector operations.
fn empty_body() -> (Body, Code) {
    let code = Code {
        abi: AbiId(0),
        locals: Vec::new(),
        arg_count: 0,
        blocks: Vec::new(),
    };
    let body = Body {
        kind: BodyKind::Function(code.clone()),
        symbol: SYMBOL.to_owned(),
        linkage: body::Linkage::External,
        visibility: Visibility::Default,
        section: None,
        layouts: LayoutTable(Vec::new()),
        constants: Vec::new(),
        allocations: Vec::new(),
        symbols: Vec::new(),
        comp_dir: String::new(),
        files: Vec::new(),
        target: TargetDescriptor {
            triple: "x86_64-unknown-linux-gnu".to_owned(),
            cpu: "x86-64".to_owned(),
            features: Vec::new(),
            pic: true,
        },
    };
    (body, code)
}

fn registers(value: Value) -> Lowered<Registers> {
    Registers::new(&[value]).ok_or_else(unsupported)
}

fn scalar(value: Val) -> Lowered<Value> {
    let Val::Scalar(value) = value else {
        return Err(unsupported());
    };
    Ok(value)
}

fn combined(lowerer: &mut Lowerer<'_>, op: Lanewise, inputs: [Registers; 2]) -> Lowered<Registers> {
    let value = lowerer.per_register(inputs, |lowerer, [x, y]| {
        lowerer.lanewise_register(op, x, y)
    })?;
    registers(scalar(value)?)
}

/// `bitselect(mask, x & y, x | y)` over `i8x8`, as the handlers lower it.
fn selected(lowerer: &mut Lowerer<'_>, arguments: &[Value]) -> Lowered<Value> {
    let [x, y, mask] = [0, 1, 2].map(|index| lowerer.retype(arguments[index], types::I8X8));
    let inputs = [registers(x)?, registers(y)?];
    let and = combined(lowerer, Lanewise::And, inputs)?;
    let or = combined(lowerer, Lanewise::Or, inputs)?;
    let arguments = [registers(mask)?, and, or];
    let value = lowerer.per_register(arguments, |lowerer, [mask, a, b]| {
        lowerer.select_register(mask, a, b)
    })?;
    scalar(value)
}

/// The low byte of the argument in every lane of an `i8x8`.
fn splatted(lowerer: &mut Lowerer<'_>, arguments: &[Value]) -> Lowered<Value> {
    let byte = lowerer.builder.ins().ireduce(types::I8, arguments[0]);
    lowerer.splat_register(types::I8X8, byte)
}

/// Builds a function that returns the bits of what `lower` makes of its
/// arguments.
fn lowered(
    mut builder: FunctionBuilder<'_>,
    config: TargetFrontendConfig,
    lower: fn(&mut Lowerer<'_>, &[Value]) -> Lowered<Value>,
) -> Lowered<()> {
    let arguments = entry(&mut builder);
    let (body, code) = empty_body();
    let target_triple = body.target.triple.parse().map_err(|_| unsupported())?;
    let mut lowerer = Lowerer {
        builder,
        body: &body,
        abis: instance::abi::AbiRecords(Vec::new()),
        code: &code,
        locals: Vec::new(),
        blocks: Vec::new(),
        ret: Passing::Ignore,
        default_call_conv: config.default_call_conv,
        target_triple,
        windows_x86_64_compiler_rt: false,
        supports_unwind: true,
        exc_ptr_slot: None,
        debug_locs: None,
        thunks: Vec::new(),
    };
    let value = lower(&mut lowerer, &arguments)?;
    let result = lowerer.retype(value, types::I64);
    lowerer.builder.ins().return_(&[result]);
    lowerer.builder.finalize(config);
    Ok(())
}

fn select_and_or(builder: FunctionBuilder<'_>, config: TargetFrontendConfig) -> Lowered<()> {
    lowered(builder, config, selected)
}

fn splat_byte(builder: FunctionBuilder<'_>, config: TargetFrontendConfig) -> Lowered<()> {
    lowered(builder, config, splatted)
}

fn target() -> io::Result<std::sync::Arc<dyn isa::TargetIsa>> {
    let mut flags = settings::builder();
    for name in ["is_pic", "enable_verifier"] {
        flags.set(name, "true").map_err(io::Error::other)?;
    }
    isa::lookup_by_name("x86_64-unknown-linux-gnu")
        .map_err(io::Error::other)?
        .finish(settings::Flags::new(flags))
        .map_err(io::Error::other)
}

fn object(case: &Case) -> io::Result<Vec<u8>> {
    let isa = target()?;
    let mut context = Context::new();
    context.func.signature.call_conv = isa.default_call_conv();
    let signature = &mut context.func.signature;
    signature
        .params
        .resize(case.params, AbiParam::new(types::I64));
    signature.returns.push(AbiParam::new(types::I64));
    let mut frontend = FunctionBuilderContext::new();
    let builder = FunctionBuilder::new(&mut context.func, &mut frontend);
    (case.build)(builder, isa.frontend_config())
        .map_err(|capability| io::Error::other(format!("{capability:?}")))?;
    context
        .compile(&*isa, &mut ControlPlane::default())
        .map_err(|error| io::Error::other(format!("{error:?}")))?;
    let compiled = context
        .compiled_code()
        .ok_or_else(|| io::Error::other("missing compiled vector function"))?;
    let extras = FunctionExtras {
        debug: None,
        thunks: Vec::new(),
    };
    let (body, _) = empty_body();
    unit::function_record(
        &body,
        &context.func,
        compiled,
        ObjectFormat::ELF_X86_64,
        (&extras, None, None),
    )
    .map_err(|capability| io::Error::other(format!("{capability:?}")))?
    .emit()
    .map_err(io::Error::other)
}

fn succeed(command: &mut Command) -> io::Result<()> {
    let status = command.status()?;
    if status.success() {
        return Ok(());
    }
    Err(io::Error::other(format!("{command:?} failed: {status}")))
}

fn link_and_run(case: &Case, directory: &Path) -> io::Result<()> {
    let [object_path, source, binary] =
        ["lanes.o", "host.rs", "host"].map(|name| directory.join(name));
    std::fs::write(&object_path, object(case)?)?;
    std::fs::write(&source, case.host)?;
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let mut link = OsString::from("link-arg=");
    link.push(&object_path);
    succeed(
        Command::new(rustc)
            .args(["--edition", "2024", "-o"])
            .arg(&binary)
            .arg(&source)
            .arg("-C")
            .arg(link),
    )?;
    succeed(&mut Command::new(&binary))
}

fn check(case: &Case) -> io::Result<()> {
    let name = format!("generate-{}-{}", case.name, std::process::id());
    let directory = std::env::temp_dir().join(name);
    std::fs::create_dir_all(&directory)?;
    let result = link_and_run(case, &directory);
    std::fs::remove_dir_all(&directory)?;
    result
}

#[test]
fn narrow_lane_read_and_insert_run_like_rust() -> io::Result<()> {
    check(&COPY)
}

#[test]
fn narrow_bitwise_and_select_run_like_rust() -> io::Result<()> {
    check(&SELECT)
}

#[test]
fn narrow_splat_runs_like_rust() -> io::Result<()> {
    check(&SPLAT)
}
