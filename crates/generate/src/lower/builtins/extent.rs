//! Dynamic layout comes from the final slice length or trait-object vtable.

use cranelift_codegen::ir::{InstBuilder, Value, types};
use instance::layout::{Fields, Layout, LayoutId, Repr, Tail};
use instance::mir::Operand;

use super::super::{Lowered, Lowerer, locals, place, unsupported};

#[derive(Clone, Copy)]
struct Extent {
    size: Value,
    align: Value,
    static_align: Option<u64>,
}

pub(super) fn measure(
    lowerer: &mut Lowerer<'_>,
    name: &str,
    type_args: &[LayoutId],
    args: &[Operand],
) -> Lowered<Value> {
    let [id] = type_args else {
        return Err(unsupported());
    };
    let layout = lowerer.layout_of(*id)?;
    let want_size = name.starts_with("size_of");
    if !is_dynamic(layout) {
        let value = if want_size { layout.size } else { layout.align };
        return place::iconst_u64(lowerer, value);
    }
    let result = dynamic_extent(lowerer, *id, args)?;
    Ok(if want_size { result.size } else { result.align })
}

fn metadata(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    let [pointer] = args else {
        return Err(unsupported());
    };
    let pointer_id = lowerer.operand_layout(pointer)?;
    if !locals::is_wide_pointer(lowerer.layout_of(pointer_id)?)? {
        return Err(unsupported());
    }
    lowerer.wide_pointer_word(pointer, 8)
}

fn is_dynamic(layout: &Layout) -> bool {
    matches!(layout.repr, Repr::Memory(Tail::Slice | Tail::TraitObject))
}

fn dynamic_extent(
    lowerer: &mut Lowerer<'_>,
    mut id: LayoutId,
    args: &[Operand],
) -> Lowered<Extent> {
    let meta = metadata(lowerer, args)?;
    let mut prefixes = Vec::new();
    let mut extent = loop {
        let layout = lowerer.layout_of(id)?;
        let Fields::Offsets(fields) = &layout.fields else {
            break tail_extent(lowerer, id, meta)?;
        };
        if prefixes.len() == lowerer.body.layouts.0.len() {
            return Err(unsupported());
        }
        let field = fields
            .iter()
            .rev()
            .find(|field| {
                lowerer
                    .body
                    .layouts
                    .get(field.layout)
                    .is_some_and(is_dynamic)
            })
            .ok_or_else(unsupported)?;
        prefixes.push((layout.align, field.offset));
        id = field.layout;
    };
    for (align, offset) in prefixes.into_iter().rev() {
        extent = struct_extent(lowerer, align, offset, extent)?;
    }
    Ok(extent)
}

fn tail_extent(lowerer: &mut Lowerer<'_>, id: LayoutId, meta: Value) -> Lowered<Extent> {
    let layout = lowerer.layout_of(id)?;
    match (&layout.fields, &layout.repr) {
        (Fields::Array { stride, .. }, Repr::Memory(Tail::Slice)) => {
            let (stride, align) = (*stride, layout.align);
            let stride = place::iconst_u64(lowerer, stride)?;
            Ok(Extent {
                size: lowerer.builder.ins().imul(meta, stride),
                align: place::iconst_u64(lowerer, align)?,
                static_align: Some(align),
            })
        }
        (Fields::Primitive, Repr::Memory(Tail::TraitObject)) => Ok(Extent {
            size: lowerer.load_mem(types::I64, meta, 8),
            align: lowerer.load_mem(types::I64, meta, 16),
            static_align: None,
        }),
        _ => Err(unsupported()),
    }
}

fn struct_extent(
    lowerer: &mut Lowerer<'_>,
    align: u64,
    offset: u64,
    tail: Extent,
) -> Lowered<Extent> {
    if let Some(required) = tail.static_align
        && (align < required || !offset.is_multiple_of(required))
    {
        return Err(unsupported());
    }
    let static_align = tail.static_align.map(|_| align);
    let sized = place::iconst_u64(lowerer, align)?;
    let align = lowerer.builder.ins().umax(sized, tail.align);
    let offset = place::iconst_u64(lowerer, offset)?;
    let offset = round_up(lowerer, offset, tail.align);
    let end = lowerer.builder.ins().iadd(offset, tail.size);
    Ok(Extent {
        size: round_up(lowerer, end, align),
        align,
        static_align,
    })
}

fn round_up(lowerer: &mut Lowerer<'_>, value: Value, align: Value) -> Value {
    let bias = lowerer.builder.ins().iadd_imm_s(align, -1);
    let biased = lowerer.builder.ins().iadd(value, bias);
    let mask = lowerer.builder.ins().ineg(align);
    lowerer.builder.ins().band(biased, mask)
}
