use super::Repo;
use crate::scan_floor::sloplint::check;

const GENERATE: &str = "crates/generate/Cargo.toml";
const RECORD: &str = "crates/gate/measurements/s10.toml";

fn manifest(version: &str) -> String {
    format!("[package]\nname = \"c\"\nversion = \"{version}\"\n")
}

fn record(yes: &str) -> String {
    format!(
        "[clean_check]\nmedian_s = 1.0\nbudget_s = 2\nhost_class = \"h\"\n\
         measured_revision = \"r\"\nmeasured_at = \"2026-01-01T00:00:00Z\"\n\
         [rebaseline]\nmedian_s = 1.0\nbudget_s = 2\nhost_class = \"h\"\n\
         measured_revision = \"r\"\nmeasured_at = \"2026-01-01T00:00:00Z\"\n{yes}"
    )
}

/// `origin/main` holds the `generate` and `instance` crates.
fn owners() -> Repo {
    let repo = Repo::new();
    repo.write(GENERATE, &manifest("1.0.0"));
    repo.write("crates/instance/Cargo.toml", &manifest("1.0.0"));
    repo.commit();
    repo
}

pub(super) fn versions() {
    for changed in ["crates/generate/src/a.rs", "crates/instance/src/a.rs"] {
        let repo = owners();
        repo.write(changed, "fn f() {}\n");
        repo.rejects("stage-version", GENERATE);
        repo.write(GENERATE, &manifest("1.0.1"));
        repo.clean();
    }
    let repo = owners();
    repo.write("crates/reference_1_100/src/project_b1.rs", "fn f() {}\n");
    repo.clean();
    committed();
}

/// A committed change fails as an uncommitted one does.
fn committed() {
    let repo = owners();
    repo.git(&["checkout", "-q", "-b", "work"]);
    repo.write("crates/generate/src/a.rs", "fn f() {}\n");
    repo.git(&["add", "-A"]);
    repo.git(&["commit", "-q", "-m", "change"]);
    repo.rejects("stage-version", GENERATE);
    repo.write(GENERATE, &manifest("1.1.0"));
    repo.git(&["add", "-A"]);
    repo.clean();
}

pub(super) fn lowered_version() {
    for changed in ["crates/generate/src/a.rs", "crates/instance/src/a.rs"] {
        let repo = owners();
        repo.write(changed, "fn f() {}\n");
        repo.write(GENERATE, &manifest("0.9.9"));
        repo.rejects("stage-version", GENERATE);
    }
}

fn version_repo(base: &str, current: &str) -> Repo {
    let repo = Repo::new();
    repo.write(GENERATE, &manifest(base));
    repo.commit();
    repo.write("crates/generate/src/a.rs", "fn f() {}\n");
    repo.write(GENERATE, &manifest(current));
    repo
}

pub(super) fn prerelease_order() {
    let ascending = [
        ("1.0.0-18446744073709551615", "1.0.0-18446744073709551616"),
        ("1.0.0-18446744073709551616", "1.0.0-100000000000000000000"),
        ("1.0.0-18446744073709551616", "1.0.0-0a"),
        ("1.0.0-18446744073709551616", "1.0.0--"),
        ("1.0.0-18446744073709551616", "1.0.0-18446744073709551616.0"),
        ("1.0.0-0", "1.0.0-1"),
        ("1.0.0-01a", "1.0.0-01b"),
        ("1.0.0-alpha-1", "1.0.0-alpha-2"),
        ("1.0.0-alpha", "1.0.0-alpha.1"),
        ("1.0.0-alpha+001", "1.0.0-alpha.1+001"),
        ("1.0.0-alpha", "1.0.0"),
        ("18446744073709551616.0.0", "100000000000000000000.0.0"),
    ];
    for (base, current) in ascending {
        version_repo(base, current).clean();
        version_repo(current, base).rejects("stage-version", GENERATE);
    }
    version_repo("1.0.0-alpha+001", "1.0.0-alpha+002").rejects("stage-version", GENERATE);
    version_repo("1.0.0-alpha+2", "1.0.0-alpha+1").rejects("stage-version", GENERATE);
}

pub(super) fn invalid_versions() {
    let invalid = [
        "1.0.0-",
        "1.0.0-.",
        "1.0.0-alpha..1",
        "1.0.0-.alpha",
        "1.0.0-alpha.",
        "1.0.0-alpha.01",
        "1.0.0-01",
        "1.0.0-00",
        "1.0.0-+1",
        "1.0.0-alpha_1",
        "1.0.0-alpha 1",
        "1.0.0+",
        "1.0.0+a..b",
        "1.0.0+a.",
        "1.0.0+.a",
        "1.0.0+a+b",
        "1.0.0+a_b",
        "01.0.0",
        "1.02.0",
        "1.0.03",
        "+1.0.0",
        "1.+0.0",
        "1.0.+1",
        "1.0.0\\n",
        "1.0.0 ",
        " 1.0.0",
        "1.0",
        "1.0.0.0",
    ];
    for bad in invalid {
        version_repo("1.0.0", bad).tool_error(GENERATE);
    }
}

pub(super) fn final_gate() {
    let repo = Repo::new();
    repo.write("crates/gate/stage", "S10");
    repo.write("crates/receipt/src/lib.rs", "fn f() {}\n");
    repo.row("Unsafe code", "crates/receipt/src/lib.rs", "S10 exit gate");
    repo.clean();
    repo.write(RECORD, &record("owner_yes_date = \"2026-01-01\"\n"));
    repo.commit();
    repo.rejects("exceptions", "CONSTRAINTS.md");
}

pub(super) fn measurements() {
    let repo = Repo::new();
    repo.write(RECORD, &record(""));
    repo.rejects("measurements", RECORD);
    repo.write(RECORD, &record("owner_yes_date = \"2026-01-01\"\n"));
    repo.clean();
    repo.commit();
    repo.write(RECORD, "");
    repo.rejects("measurements", RECORD);
    repo.write(RECORD, "not toml");
    repo.tool_error(RECORD);
}

pub(super) fn sloplint() {
    let scratch = crate::fixture::Scratch::new();
    let report = scratch.path().join("report.json");
    let entry =
        |path: &str| format!("{{\"rule\":\"r\",\"path\":\"{path}\",\"line\":1,\"message\":\"m\"}}");
    let document = |path: &str, skipped: u8| {
        format!(
            "{{\"findings\":[{}],\"summary\":{{\"skipped\":{skipped}}}}}",
            entry(path)
        )
    };
    let count = |text: &str| {
        scratch.write("report.json", text);
        let mut findings = Vec::new();
        check(&report, &mut findings).map(|()| findings.len()).ok()
    };
    assert_eq!(count(&document("crates/receipt/src/lib.rs", 1)), Some(2));
    assert_eq!(count(&document("crates/gate/corpus/a.rs", 0)), Some(0));
    assert_eq!(count("{"), None);
}
