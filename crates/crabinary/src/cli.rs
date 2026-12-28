//! The command grammar of `crab`, over the raw arguments after the program name.

use std::ffi::OsString;

/// The text of `crab --help`.
pub const HELP: &str = "\
Usage: crab <command>

Commands:
  doctor    check the pinned toolchain and the host tools
  build     build a package through Cargo
  check     check a package through Cargo
  run       run a package through Cargo
  test      test a package through Cargo
  bench     benchmark a package through Cargo

Options:
  --help    print this help
";

/// The command line, classified.
#[derive(Debug, PartialEq, Eq)]
pub enum Invocation {
    /// Print [`HELP`] and exit 0.
    Help,
    /// A compiler version query: the pinned compiler answers it.
    Version,
    /// Run `doctor`.
    Doctor,
    /// Run a Cargo command through the compiler role.
    Cargo,
    /// End with a diagnostic and a receipt, without running anything.
    Refuse(Refusal),
}

/// A command line that ends at the grammar.
#[derive(Debug, PartialEq, Eq)]
pub struct Refusal {
    /// Why it ends.
    pub kind: RefusalKind,
    /// The command name, or the unknown word.
    pub command: String,
    /// How many leading arguments the command name takes.
    pub words: usize,
}

/// The `<name>` of a refusal diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefusalKind {
    /// An unknown command word.
    UnknownCommand,
    /// Invalid flag grammar for a delivered command.
    FlagGrammar,
    /// A command of a later delivery stage.
    NotDelivered,
    /// `repl` or `eval`.
    Deferred,
}

pub(crate) fn escaped(text: &str) -> String {
    text.replace('\r', "\\r").replace('\n', "\\n")
}

impl Refusal {
    /// The `crab: <name>: <cause>: <next action>` line with its line feed.
    pub fn diagnostic(&self) -> String {
        let command = escaped(&self.command);
        let (name, cause) = match self.kind {
            RefusalKind::UnknownCommand => ("UnknownCommand", command),
            RefusalKind::FlagGrammar => ("FlagGrammar", format!("invalid arguments for {command}")),
            RefusalKind::NotDelivered => (
                "NotDelivered",
                format!("{command} is not available in this build"),
            ),
            RefusalKind::Deferred => ("Deferred", format!("{command} is deferred")),
        };
        format!("crab: {name}: {cause}: run crab --help\n")
    }

    /// 1 for a flag grammar error, 101 for every other refusal (D31, D50).
    pub fn exit_code(&self) -> u8 {
        match self.kind {
            RefusalKind::FlagGrammar => 1,
            RefusalKind::UnknownCommand | RefusalKind::NotDelivered | RefusalKind::Deferred => 101,
        }
    }
}

fn refuse(kind: RefusalKind, command: impl Into<String>, words: usize) -> Invocation {
    Invocation::Refuse(Refusal {
        kind,
        command: command.into(),
        words,
    })
}

fn store(args: &[OsString]) -> Invocation {
    let Some(sub) = args.get(1) else {
        return refuse(RefusalKind::UnknownCommand, "store", 1);
    };
    let sub = sub.to_string_lossy();
    match &*sub {
        "verify" | "gc" | "du" => refuse(RefusalKind::NotDelivered, format!("store {sub}"), 2),
        _ => refuse(RefusalKind::UnknownCommand, sub, 2),
    }
}

/// Classifies the arguments after the program name.
pub fn parse(args: &[OsString]) -> Invocation {
    let Some(first) = args.first() else {
        return refuse(RefusalKind::UnknownCommand, "", 0);
    };
    let first = first.to_string_lossy();
    match &*first {
        "-V" | "-vV" | "-Vv" | "--version" if args.len() == 1 => Invocation::Version,
        "--help" => Invocation::Help,
        "doctor" if args.len() == 1 => Invocation::Doctor,
        "doctor" => refuse(RefusalKind::FlagGrammar, first, 1),
        "repl" | "eval" => refuse(RefusalKind::Deferred, first, 1),
        "store" => store(args),
        "build" | "check" | "run" | "test" | "bench" => Invocation::Cargo,
        "fmt" | "lint" | "doc" | "explain" | "watch" | "audit" | "dap" | "lsp" => {
            refuse(RefusalKind::NotDelivered, first, 1)
        }
        _ => refuse(RefusalKind::UnknownCommand, first, 1),
    }
}
