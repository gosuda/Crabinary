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

pub(super) fn assert_projected_orderings(
    found: &[(&str, &[u128])],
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
        .filter(|(found_name, _)| *found_name == name)
        .map(|(_, args)| args.to_vec())
        .collect();
    assert_eq!(
        actual, expected,
        "{name} does not project ordering constants bound to the source call sequence: {found:?}"
    );
}

pub(super) fn assert_projected_ordering(found: &[(&str, &[u128])], name: &str, args: &[u128]) {
    assert!(
        found
            .iter()
            .any(|(found_name, found_args)| *found_name == name && *found_args == args),
        "{name} is not projected with exact ordering constants: {found:?}"
    );
}
