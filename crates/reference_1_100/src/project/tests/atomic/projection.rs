use instance::body::BodyKind;
use instance::record::RawInstance;
use instance::terminator::{Callee, TerminatorKind};

pub(super) fn intrinsic_shape(block: &instance::mir::Block) -> Option<(&str, &[u128])> {
    let TerminatorKind::Call {
        callee: Callee::Intrinsic {
            name, const_args, ..
        },
        ..
    } = &block.terminator.kind
    else {
        return None;
    };
    Some((name.as_str(), const_args.as_slice()))
}

pub(super) fn body_intrinsics(
    item: &RawInstance,
) -> impl Iterator<Item = (&str, &str, &[u128])> + '_ {
    let code = match &item.body.kind {
        BodyKind::Function(code) => Some(code),
        _ => None,
    };
    let symbol = item.body.symbol.as_str();
    code.into_iter().flat_map(move |code| {
        code.blocks.iter().filter_map(move |block| {
            intrinsic_shape(block).map(|(name, args)| (symbol, name, args))
        })
    })
}

pub(super) fn assert_projected_orderings(
    found: &[(&str, &str, &[u128])],
    name: &str,
    orderings: &[u128],
    trailing: &[u128],
) {
    let expected: Vec<Vec<u128>> = orderings
        .iter()
        .map(|ordering| [vec![*ordering], trailing.to_vec()].concat())
        .collect();
    let actual: Vec<Vec<u128>> = found
        .iter()
        .filter(|(_, found_name, _)| *found_name == name)
        .map(|(_, _, args)| args.to_vec())
        .collect();
    assert_eq!(
        actual, expected,
        "{name} does not project ordering constants bound to the source call sequence: {found:?}"
    );
}

pub(super) fn assert_projected_orderings_in_body(
    found: &[(&str, &str, &[u128])],
    symbol: &str,
    name: &str,
    orderings: &[u128],
) {
    let expected: Vec<Vec<u128>> = orderings.iter().map(|ordering| vec![*ordering]).collect();
    let actual: Vec<Vec<u128>> = found
        .iter()
        .filter(|(found_symbol, found_name, _)| *found_symbol == symbol && *found_name == name)
        .map(|(_, _, args)| args.to_vec())
        .collect();
    assert_eq!(
        actual, expected,
        "{name} is not bound to the {symbol} source-body call sequence: {found:?}"
    );
}

pub(super) fn assert_projected_ordering(
    found: &[(&str, &str, &[u128])],
    name: &str,
    args: &[u128],
) {
    assert!(
        found
            .iter()
            .any(|(_, found_name, found_args)| *found_name == name && *found_args == args),
        "{name} is not projected with exact ordering constants: {found:?}"
    );
}
