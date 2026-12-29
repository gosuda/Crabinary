//! Private dep-info inventory of a staged attempt. The rustc 1.101.0
//! dep-info grammar and output-path derivation live in
//! `crate::compiler_1_101::dep_info`; filesystem capture stays here.

use std::borrow::Cow;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::compiler_1_101::dep_info;

use super::{Staging, emissions, extra_filename, flag_text, options};

pub(super) struct Capture {
    pub(super) path: PathBuf,
    pub(super) stdout: bool,
}

impl Drop for Capture {
    fn drop(&mut self) {
        if let Some(directory) = self.path.parent() {
            super::remove_private(directory);
        }
    }
}

impl Capture {
    pub(super) fn add_inventory(&self, args: &mut Vec<OsString>) {
        if self.stdout {
            return;
        }
        let link = match flag_text(args, "--emit") {
            None => "link,",
            Some(_) => "",
        };
        let path = self.path.display();
        args.push(format!("--emit={link}dep-info={path}").into());
    }
}

pub(super) fn capture(args: &[OsString]) -> io::Result<Option<Capture>> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let outputs = emissions(args);
    let single = dep_info::single_output(flag_text(args, "-o"), &outputs);
    let stdout = match outputs.get("dep-info") {
        None => false,
        Some(path) if path.or(single) == Some("-") => true,
        Some(_) => return Ok(None),
    };
    if stdout && dep_info::another_stdout(&outputs, single) {
        return Ok(None);
    }
    let pid = platform::process::current_process_id();
    let id = NEXT.fetch_add(1, Ordering::SeqCst);
    let temporary = platform::fs::temporary_root()?;
    let parent = match temporary.to_str() {
        Some(path) if !path.contains(',') => path,
        _ => "/tmp",
    };
    let name = format!(".crabinary-deps-{pid}-{id}");
    platform::fs::ContainedDirectory::create_new_private_child(Path::new(parent), &name)?;
    let directory = Path::new(parent).join(name);
    Ok(Some(Capture {
        path: directory.join("inputs"),
        stdout,
    }))
}

#[derive(Default)]
pub(super) struct Dependencies {
    text: String,
    stdout: bool,
}

impl Dependencies {
    pub(super) fn sources(&self) -> impl Iterator<Item = Cow<'_, str>> {
        self.text.lines().filter_map(dep_info::empty_rule_source)
    }

    pub(super) fn emit(self, stdout: &mut impl Write) -> Result<(), PathBuf> {
        if !self.stdout {
            return Ok(());
        }
        stdout
            .write_all(self.text.as_bytes())
            .and_then(|()| stdout.flush())
            .map_err(|_| PathBuf::from("-"))
    }
}

pub(super) fn prepare(staging: &Staging) -> Result<Dependencies, PathBuf> {
    if let Some(capture) = &staging.capture {
        let path = &capture.path;
        let text = fs::read_to_string(path).map_err(|_| path.clone())?;
        return Ok(Dependencies {
            text: if capture.stdout {
                dep_info::rebase_dep_info(&text, &staging.tag, path.to_str())
            } else {
                text
            },
            stdout: capture.stdout,
        });
    }
    let path = public_file(options(&staging.args))?;
    let text = fs::read_to_string(&path).map_err(|_| path.clone())?;
    let rebased = dep_info::rebase_dep_info(&text, &staging.tag, None);
    if rebased.len() != text.len() {
        fs::write(&path, &rebased).map_err(|_| path)?;
    }
    Ok(Dependencies {
        text: rebased,
        stdout: false,
    })
}

fn public_file(args: &[OsString]) -> Result<PathBuf, PathBuf> {
    let outputs = emissions(args);
    dep_info::public_dep_info_path(&dep_info::PublicPath {
        outputs: &outputs,
        dash_o: flag_text(args, "-o"),
        out_dir: flag_text(args, "--out-dir"),
        crate_name: flag_text(args, "--crate-name"),
        extra_filename: extra_filename(args),
    })
}
