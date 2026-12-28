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
        "{name} does not project the expected ordering constant sequence: {found:?}"
    );
}

pub(super) fn assert_projected_orderings_in_body(
    found: &[(&str, &str, &[u128])],
    symbol: &str,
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
        .filter(|(found_symbol, found_name, _)| *found_symbol == symbol && *found_name == name)
        .map(|(_, _, args)| args.to_vec())
        .collect();
    assert_eq!(
        actual, expected,
        "{name} is not bound to the {symbol} source-body call sequence: {found:?}"
    );
}

pub(super) fn assert_projected_cas_orderings(found: &[(&str, &str, &[u128])], name: &str) {
    use instance::terminator::{
        ATOMIC_ORDERING_ACQ_REL, ATOMIC_ORDERING_ACQUIRE, ATOMIC_ORDERING_RELAXED,
        ATOMIC_ORDERING_RELEASE, ATOMIC_ORDERING_SEQ_CST,
    };

    let seq = ATOMIC_ORDERING_SEQ_CST;
    let acqrel = ATOMIC_ORDERING_ACQ_REL;
    let release = ATOMIC_ORDERING_RELEASE;
    let acquire = ATOMIC_ORDERING_ACQUIRE;
    let relaxed = ATOMIC_ORDERING_RELAXED;
    let expected: Vec<Vec<u128>> = [
        [seq, seq],
        [seq, acquire],
        [seq, relaxed],
        [acqrel, seq],
        [acqrel, acquire],
        [acqrel, relaxed],
        [release, seq],
        [release, acquire],
        [release, relaxed],
        [acquire, seq],
        [acquire, acquire],
        [acquire, relaxed],
        [relaxed, seq],
        [relaxed, acquire],
        [relaxed, relaxed],
    ]
    .into_iter()
    .map(Vec::from)
    .collect();
    let actual: Vec<Vec<u128>> = found
        .iter()
        .filter(|(_, found_name, _)| *found_name == name)
        .map(|(_, _, args)| args.to_vec())
        .collect();
    assert_eq!(
        actual, expected,
        "{name} does not project the exact pinned compare-exchange ordering matrix: {found:?}"
    );
}
