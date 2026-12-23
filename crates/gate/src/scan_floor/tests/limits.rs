use super::Repo;

const SOURCE: &str = "crates/receipt/src/lib.rs";

pub(super) fn sizes() {
    let repo = Repo::new();
    repo.write(SOURCE, &"fn f() {}\n".repeat(400));
    repo.clean();
    repo.write(SOURCE, &"fn f() {}\n".repeat(401));
    repo.rejects("module-size", SOURCE);
    proofs();
}

fn proofs() {
    let repo = Repo::new();
    repo.write("crates/gate/stage", "S1");
    let proof = |steps: usize| format!("THEOREM T == TRUE\n{}<1> QED\n====\n", "x\n".repeat(steps));
    repo.write("models/a.tla", &proof(38));
    repo.clean();
    repo.write("models/a.tla", &proof(39));
    repo.rejects("proof-size", "models/a.tla");
}

fn letter(at: usize) -> String {
    let code = b'A' + u8::try_from(at % 26).unwrap_or_default();
    char::from(code).to_string()
}

/// A specification with one machine of these sizes, declared as `declared` states.
fn spec(states: usize, transitions: usize, variables: usize, declared: usize) -> String {
    let mut rows = String::new();
    for at in 0..transitions {
        let (from, to) = (letter(at % states), letter((at + 1) % states));
        rows.push_str("| t | ");
        rows.push_str(&from);
        rows.push_str(" | ");
        rows.push_str(&to);
        rows.push_str(" | g | e |\n");
    }
    let names = vec!["v"; variables].join(", ");
    format!(
        "| machine | crate | states | transitions | variables | first delivery stage |\n\
         |---|---|---|---|---|---|\n\
         | M | c | {declared} | {transitions} | {variables} | S1 |\n\n\
         ## Machines\n\n- M(x). S: A. V: {names}. T: t.\n\n\
         | M | from | to | guard | effect |\n|---|---|---|---|---|\n{rows}"
    )
}

pub(super) fn machines() {
    let repo = Repo::new();
    repo.write("SPEC.md", &spec(7, 12, 4, 7));
    repo.clean();
    for text in [
        spec(8, 12, 4, 8),
        spec(7, 13, 4, 7),
        spec(7, 12, 5, 7),
        spec(6, 12, 4, 7),
    ] {
        repo.write("SPEC.md", &text);
        repo.rejects("machine-size", "SPEC.md");
    }
}

fn function(decisions: usize) -> String {
    let body = "if x {}\n".repeat(decisions);
    format!("fn f(x: bool) {{\n{body}}}\n")
}

pub(super) fn cyclomatic() {
    let repo = Repo::new();
    repo.write(SOURCE, &function(8));
    repo.clean();
    repo.write(SOURCE, &function(9));
    repo.rejects("complexity", SOURCE);
    uncounted();
    nested();
}

/// A score of 9 with tokens that look like decisions.
fn uncounted() {
    let repo = Repo::new();
    let ifs = "if x {}\n".repeat(8);
    let text = format!(
        "fn f<T>(x: bool, t: &T) where T: for<'a> Fn(&'a u8) + ?Sized {{\n{ifs}\
         let _ = &&x;\nlet _c = || 1;\nassert!(x && x);\n}}\n\
         impl Tr for S {{}}\n"
    );
    repo.write(SOURCE, &text);
    repo.clean();
}

fn nested() {
    let inner = "if x {}\n".repeat(8);
    let text = |first: &str, second: &str| {
        format!(
            "fn f(x: bool) {{\n{inner}fn g(x: bool) {{\n{inner}{first}}}\n\
             let c = |x: bool| {{\n{inner}{second}}};\n}}\n"
        )
    };
    let repo = Repo::new();
    repo.write(SOURCE, &text("", ""));
    repo.clean();
    for changed in [text("if x {}\n", ""), text("", "if x {}\n")] {
        repo.write(SOURCE, &changed);
        repo.rejects("complexity", SOURCE);
    }
    arms();
}

/// Arms after the first count; guards do not.
fn arms() {
    let repo = Repo::new();
    let text = |arms: usize| {
        let arms = "1 if x => {}\n".repeat(arms);
        format!("fn f(x: bool, n: u8) {{\nmatch n {{\n{arms}}}\n}}\n")
    };
    repo.write(SOURCE, &text(9));
    repo.clean();
    repo.write(SOURCE, &text(10));
    repo.rejects("complexity", SOURCE);
}

pub(super) fn unparseable() {
    for source in ["fn f() {\n", "fn f(n: u8) { match n }\n"] {
        let repo = Repo::new();
        repo.write(SOURCE, source);
        repo.tool_error(SOURCE);
    }
}
