use crabinary_engine::adapter::{
    AdapterResponse, InspectOverlayRequest, OverlayQuery, SelectionRangeItem,
    SelectionRangesPayload, SnapshotHash, U32SliceView,
};

use crate::overlay::OverlaySessionState;
use crate::tests::{empty_str_list, saved_disk};

fn selections(text: &str, offsets: &[u32]) -> Vec<SelectionRangeItem> {
    let request = InspectOverlayRequest {
        request_id: 1,
        session_id: 1,
        document_generation: 1,
        base: saved_disk(1),
        overlay_hash: SnapshotHash::hash_bytes(text.as_bytes()),
        workspace_root: "",
        document_path: "src/lib.rs",
        document_version: 1,
        document_text: text,
        trusted: false,
        rustc_args: empty_str_list(),
        query: OverlayQuery::SelectionRanges {
            byte_offsets: U32SliceView::from_slice(offsets),
        },
    };
    let AdapterResponse::OverlayResult {
        complete, payload, ..
    } = OverlaySessionState::default()
        .inspect_overlay(&request)
        .unwrap()
    else {
        panic!("expected overlay selections");
    };
    assert!(complete, "valid syntax should yield complete selections");
    let nodes = SelectionRangesPayload::from_payload_bytes(&payload)
        .unwrap()
        .0;
    for child in &nodes {
        if let Some(index) = child.parent {
            let parent = nodes[usize::try_from(index).unwrap()];
            assert!(
                parent.byte_start <= child.byte_start
                    && child.byte_end <= parent.byte_end
                    && (parent.byte_start, parent.byte_end) != (child.byte_start, child.byte_end),
                "{parent:?} must strictly contain {child:?}"
            );
        } else {
            assert_eq!(
                (child.byte_start, child.byte_end),
                (0, u32::try_from(text.len()).unwrap())
            );
        }
    }
    nodes
}

#[test]
fn pinned_selection_uses_right_sibling_and_preserves_document_edges() {
    let nodes = selections("fn a(){}fn b(){}", &[8, 0, 16]);
    let leaves = nodes
        .iter()
        .enumerate()
        .filter(|&(index, _)| {
            let index = u32::try_from(index).unwrap();
            !nodes.iter().any(|other| other.parent == Some(index))
        })
        .map(|(_, node)| (node.byte_start, node.byte_end));
    assert!(
        leaves.eq([(8, 16), (0, 8), (8, 16)]),
        "wrong selection for a cursor: {nodes:?}"
    );
    assert_eq!(
        selections("", &[0]),
        [SelectionRangeItem {
            byte_start: 0,
            byte_end: 0,
            parent: None
        }]
    );
}

#[test]
fn pinned_selection_keeps_enclosing_function_at_adjacent_statements() {
    let nodes = selections("fn a(){}fn b(){1;2}", &[17]);
    let expression = nodes
        .iter()
        .find(|node| (node.byte_start, node.byte_end) == (17, 18))
        .expect("missing right expression");
    let mut chain = std::iter::successors(Some(expression), |node| {
        node.parent
            .map(|index| &nodes[usize::try_from(index).unwrap()])
    });
    assert!(
        chain.any(|node| (node.byte_start, node.byte_end) == (8, 19)),
        "missing enclosing function: {nodes:?}"
    );
}
