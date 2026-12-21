use super::*;

#[test]
fn every_line_ending_counts_once_including_terminal_empty_lines() {
    for (text, count) in [("", 1), ("a\r\nb\n", 3), ("\r\n\n\r", 4), ("😄\rX", 2)] {
        assert_eq!(build_line_index(text).unwrap().line_count(), count);
    }
}

#[test]
fn exact_utf16_boundaries_exclude_partial_scalars_and_newlines() {
    let text = "a😀b\r\né中\n";
    let index = build_line_index(text).unwrap();
    for (byte, line, column) in [
        (0, 0, 0),
        (1, 0, 1),
        (5, 0, 3),
        (6, 0, 4),
        (8, 1, 0),
        (10, 1, 1),
        (13, 1, 2),
        (14, 2, 0),
    ] {
        assert_eq!(index.byte_offset(text, line, column), Some(byte));
        assert_eq!(index.utf16_position(text, byte), Some((line, column)));
    }
    for byte in [2, 3, 4, 7, 9, 11, 12, 15] {
        assert_eq!(index.utf16_position(text, byte), None);
    }
    assert_eq!(index.byte_offset(text, 0, 2), None);
    assert_eq!(index.byte_offset(text, 3, 0), None);
    assert_eq!(index.byte_offset(text, 0, u32::MAX), Some(6));
}

#[test]
fn ordered_changes_are_atomic_and_only_full_sync_repairs_lost_versions() {
    let mut docs = Documents::default();
    docs.open("lib.rs".into(), 1, "a😀b\r\nx".into()).unwrap();
    let original = docs.open["lib.rs"].overlay.document_generation();
    let first = Change {
        range: Some((0, 3)..(1, 0)),
        text: "!\nnew ",
    };
    let second = Change {
        range: Some((1, 4)..(1, 5)),
        text: "word",
    };
    docs.change("lib.rs", 3, &[first.clone(), second]).unwrap();
    let before = "a😀!\nnew word";
    assert_eq!(docs.open["lib.rs"].overlay.text(), before);
    let invalid = Change {
        range: Some((0, 2)..(0, 3)),
        text: "",
    };
    assert!(docs.change("lib.rs", 4, &[first, invalid]).is_err());
    let doc = &docs.open["lib.rs"];
    assert_eq!(doc.overlay.text(), before);
    assert_eq!(doc.overlay.version(), 3);
    assert!(!doc.synced);
    let delta = Change {
        range: Some((0, 0)..(0, 1)),
        text: "a",
    };
    assert!(docs.change("lib.rs", 5, &[delta]).is_err());
    let full = Change {
        range: None,
        text: "restored",
    };
    assert!(
        docs.change("lib.rs", 3, std::slice::from_ref(&full))
            .is_err()
    );
    docs.change("lib.rs", 6, &[full]).unwrap();
    assert!(docs.open["lib.rs"].synced);
    assert_eq!(docs.open["lib.rs"].overlay.text(), "restored");
    docs.close("lib.rs");
    docs.open("lib.rs".into(), 1, before.into()).unwrap();
    assert_ne!(docs.open["lib.rs"].overlay.document_generation(), original);
}

#[test]
fn a_delayed_full_sync_cannot_undo_a_newer_rejected_change() {
    let mut docs = Documents::default();
    docs.open("doc.rs".into(), 1, "old".into()).unwrap();
    let broken = Change {
        range: Some((3, 0)..(4, 0)),
        text: "",
    };
    assert!(docs.change("doc.rs", 5, &[broken]).is_err());
    let delayed = Change {
        range: None,
        text: "stale",
    };
    assert!(docs.change("doc.rs", 3, &[delayed]).is_err());
    assert_eq!(docs.open["doc.rs"].overlay.text(), "old");
    assert!(!docs.open["doc.rs"].synced);
}

#[test]
fn cancelled_edit_batch_preserves_snapshot_and_requires_a_newer_full_sync() {
    let mut docs = Documents::default();
    docs.open("batch.rs".into(), 1, "a😀\r\nz".into()).unwrap();
    let snapshot = docs.open.clone();
    let edits = vec![
        Change {
            range: Some((1, 0)..(1, 0)),
            text: "x",
        };
        4096
    ];
    let mut remaining = 10;
    let result = docs.change_with_checkpoint("batch.rs", 3, &edits, || {
        remaining -= 1;
        if remaining == 0 {
            return Err(CrabinaryError::Cancelled);
        }
        Ok(())
    });
    assert!(matches!(result, Err(CrabinaryError::Cancelled)));
    let document = &docs.open["batch.rs"];
    assert!(!document.synced);
    assert_eq!(document.overlay.text(), "a😀\r\nz");
    assert_eq!(document.overlay.version(), 1);
    assert!(Arc::ptr_eq(&document.index, &snapshot["batch.rs"].index));
    assert!(snapshot["batch.rs"].synced);
    assert!(docs.change("batch.rs", 4, &edits[..1]).is_err());
    let restore = Change {
        range: None,
        text: "restored",
    };
    assert!(
        docs.change("batch.rs", 3, std::slice::from_ref(&restore))
            .is_err()
    );
    docs.change("batch.rs", 5, &[restore]).unwrap();
    assert_eq!(docs.open["batch.rs"].overlay.text(), "restored");
    assert!(docs.open["batch.rs"].synced);
}

#[test]
fn oversized_batch_is_rejected_without_committing_a_prefix() {
    let mut docs = Documents::default();
    docs.open("batch.rs".into(), 1, "original".into()).unwrap();
    let edits = vec![
        Change {
            range: Some((0, 0)..(0, 1)),
            text: "x",
        };
        MAX_CHANGES + 1
    ];
    assert!(docs.change("batch.rs", 2, &edits).is_err());
    let document = &docs.open["batch.rs"];
    assert!(!document.synced);
    assert_eq!(document.overlay.text(), "original");
    assert_eq!(document.overlay.version(), 1);
}

#[test]
fn thousands_of_ordered_edits_preserve_distant_crlf_and_utf16_positions() {
    let mut docs = Documents::default();
    let tail = "😀abc\r\n".repeat(32_768);
    docs.open("batch.rs".into(), 1, format!("x\r{tail}"))
        .unwrap();
    let mut edits = vec![
        Change {
            range: Some((0, 1)..(0, 1)),
            text: "é",
        };
        4096
    ];
    edits.extend([
        Change {
            range: Some((1, 0)..(1, 0)),
            text: "\n",
        },
        Change {
            range: Some((32_768, 2)..(32_768, u32::MAX)),
            text: "中",
        },
    ]);
    docs.change("batch.rs", 2, &edits).unwrap();
    let document = &docs.open["batch.rs"];
    let expected = format!(
        "x{}\r\n{}😀中\r\n",
        "é".repeat(4096),
        "😀abc\r\n".repeat(32_767)
    );
    assert_eq!(document.overlay.text(), expected);
    assert_eq!(document.index.line_count(), 32_770);
    assert_eq!(document.index.byte_offset(&expected, 32_768, 1), None);
    assert_eq!(document.index.utf16_position(&expected, 8194), None);
    assert_eq!(*document.index, build_line_index(&expected).unwrap());
}

#[test]
fn clamped_empty_line_edits_join_crlf_on_either_block_edge() {
    let mut docs = Documents::default();
    let prefix = "a".repeat(4095);
    let suffix = "b".repeat(8192);
    for (middle, line, column, insert) in [("\r\r", 1, 99, "\n"), ("x\n", 0, 4096, "\r")] {
        docs.open("edges.rs".into(), 1, format!("{prefix}{middle}{suffix}"))
            .unwrap();
        let edits = [
            Change {
                range: Some((line, column)..(line, column)),
                text: insert,
            },
            Change {
                range: Some((1, 0)..(1, 0)),
                text: "!",
            },
        ];
        docs.change("edges.rs", 2, &edits).unwrap();
        let expected = if line == 1 {
            format!("{prefix}\r\n!\r{suffix}")
        } else {
            format!("{prefix}x\r\n!{suffix}")
        };
        let document = &docs.open["edges.rs"];
        assert_eq!(document.overlay.text(), expected);
        assert_eq!(*document.index, build_line_index(&expected).unwrap());
    }
}
