use receipt::digest::Digest;
use receipt::keys::Pin;

use super::{EPOCHS, MANIFEST, Request, TABLE, VERSIONS, reconcile};
use crate::fixture::{Scratch, population};

fn pin() -> Pin {
    Pin::new(Digest::of(b"pin"))
}

/// The canonical row of `capability` in a tree whose epoch is `epoch`.
fn row(capability: &str, epoch: u64) -> String {
    row_for(capability, epoch, "x86_64-unknown-linux-gnu")
}

fn row_for(capability: &str, epoch: u64, target: &str) -> String {
    let corpus = Digest::of(br#"{"cases":[]}"#).to_hex();
    let population = Digest::of(population(capability, &[]).as_bytes()).to_hex();
    let pin = pin().digest().to_hex();
    format!(
        r#"{{"binding":{{"corpus":"{corpus}","epoch":{epoch},"pin":"{pin}","population":"{population}","stage_version":"0.1.0","target":"{target}"}},"capability":"{capability}"}}"#
    )
}

fn table(rows: &[String]) -> String {
    format!(r#"{{"rows":[{}]}}"#, rows.join(","))
}

/// A tree with an invalidated row (`syntax.a`) and two current ones.
fn tree() -> Scratch {
    let scratch = Scratch::new();
    scratch.write(MANIFEST, r#"{"cases":[]}"#);
    scratch.write(VERSIONS, r#"{"syntax":"0.1.0"}"#);
    scratch.write(EPOCHS, r#"{"syntax.a":2,"syntax.b":1,"syntax.c":1}"#);
    for name in ["syntax.a", "syntax.b", "syntax.c"] {
        let file = format!("crates/gate/corpus/population/{name}.json");
        scratch.write(&file, &population(name, &[]));
    }
    let rows = [row("syntax.a", 1), row("syntax.b", 1), row("syntax.c", 1)];
    scratch.write(TABLE, &table(&rows));
    scratch
}

fn request<'a>(scratch: &'a Scratch, names: &[&str], verify_authority: bool) -> Request<'a> {
    Request {
        root: scratch.path(),
        pin: pin(),
        withdraw: names.iter().map(|name| name.parse().unwrap()).collect(),
        verify_authority,
        adapter: None,
    }
}

#[test]
fn removes_the_invalidated_and_the_selected_row_once() {
    check_removes_the_invalidated_and_the_selected_row_once();
}

fn check_removes_the_invalidated_and_the_selected_row_once() {
    let scratch = tree();
    let epochs = scratch.read(EPOCHS);
    let request = request(&scratch, &["syntax.b"], false);
    let lines = reconcile(&request).unwrap();
    let expected = [row("syntax.a", 1), row("syntax.b", 1)].map(|row| format!("removed {row}"));
    assert_eq!(lines, expected);
    let left = table(&[row("syntax.c", 1)]).into_bytes();
    assert_eq!(scratch.read(TABLE), left);
    assert_eq!(reconcile(&request).unwrap(), Vec::<String>::new());
    assert_eq!(scratch.read(TABLE), left);
    assert_eq!(scratch.read(EPOCHS), epochs);
}

#[test]
fn a_bad_selection_changes_nothing() {
    check_a_bad_selection_changes_nothing();
}

fn check_a_bad_selection_changes_nothing() {
    let scratch = tree();
    let before = scratch.read(TABLE);
    for names in [&["syntax.unheard"][..], &["syntax.b", "syntax.b"]] {
        let failure = reconcile(&request(&scratch, names, false)).unwrap_err();
        assert_eq!(failure.code, 2, "{}", failure.message);
    }
    assert_eq!(scratch.read(TABLE), before);
}

#[test]
fn verification_reports_a_change_and_keeps_the_committed_files() {
    check_verification_reports_a_change_and_keeps_the_committed_files();
}

fn check_verification_reports_a_change_and_keeps_the_committed_files() {
    let scratch = tree();
    let before = scratch.read(TABLE);
    let failure = reconcile(&request(&scratch, &[], true)).unwrap_err();
    assert_eq!(failure.code, 1);
    assert_eq!(scratch.read(TABLE), before);
}

#[test]
fn a_withdrawal_removes_only_the_changed_row_and_writes_the_packaging_line() {
    check_a_withdrawal_removes_only_the_changed_row_and_writes_the_packaging_line();
}

fn check_a_withdrawal_removes_only_the_changed_row_and_writes_the_packaging_line() {
    let scratch = tree();
    let epochs = scratch.read(EPOCHS);
    let mut request = request(&scratch, &[], false);
    request.adapter = Some("adapter".to_owned());
    let lines = reconcile(&request).unwrap();
    assert_eq!(lines, [format!("removed {}", row("syntax.a", 1))]);
    let left = table(&[row("syntax.b", 1), row("syntax.c", 1)]);
    assert_eq!(scratch.read(TABLE), left.as_bytes());
    assert_eq!(scratch.read(EPOCHS), epochs);
    let digest = Digest::of(left.as_bytes()).to_hex();
    let packaging = format!("embedded adapter adapter grants {digest}\n");
    assert_eq!(
        scratch.read("target/gate/packaging.txt"),
        packaging.as_bytes()
    );
    std::fs::remove_file(scratch.path().join("target/gate/packaging.txt")).unwrap();
    assert_eq!(reconcile(&request).unwrap(), Vec::<String>::new());
    assert_eq!(
        scratch.read("target/gate/packaging.txt"),
        packaging.as_bytes()
    );
}

#[test]
fn preserves_a_current_row_of_another_compilation_target() {
    check_preserves_a_current_row_of_another_compilation_target();
}

fn check_preserves_a_current_row_of_another_compilation_target() {
    let scratch = tree();
    let row = row_for("syntax.c", 1, "aarch64-unknown-linux-gnu");
    let before = table(&[row]);
    scratch.write(TABLE, &before);
    assert_eq!(
        reconcile(&request(&scratch, &[], false)).unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(scratch.read(TABLE), before.into_bytes());
}

#[test]
fn reconciling_a_stale_row_keeps_both_targets_of_a_live_capability() {
    check_reconciling_a_stale_row_keeps_both_targets_of_a_live_capability();
}

fn check_reconciling_a_stale_row_keeps_both_targets_of_a_live_capability() {
    let scratch = tree();
    let stale = row("syntax.a", 1);
    let foreign = row_for("syntax.b", 1, "aarch64-unknown-linux-gnu");
    let bootstrap = row("syntax.b", 1);
    let before = table(&[stale.clone(), foreign.clone(), bootstrap.clone()]);
    scratch.write(TABLE, &before);
    assert_eq!(
        reconcile(&request(&scratch, &[], false)).unwrap(),
        [format!("removed {stale}")]
    );
    assert_eq!(scratch.read(TABLE), table(&[foreign, bootstrap]).as_bytes());
}

#[test]
fn duplicate_target_rows_are_refused_before_withdrawal() {
    check_duplicate_target_rows_are_refused_before_withdrawal();
}

fn check_duplicate_target_rows_are_refused_before_withdrawal() {
    let scratch = tree();
    let before = table(&[row("syntax.b", 1), row("syntax.b", 2)]);
    scratch.write(TABLE, &before);
    let failure = reconcile(&request(&scratch, &["syntax.b"], false)).unwrap_err();
    assert_eq!(failure.code, 2);
    assert_eq!(scratch.read(TABLE), before.as_bytes());
}
