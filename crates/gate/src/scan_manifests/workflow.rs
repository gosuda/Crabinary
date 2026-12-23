//! Each `uses:` line names a full commit digest.

use std::path::Path;

use super::Finding;

pub(super) fn check(path: &Path, bytes: &[u8], findings: &mut Vec<Finding>) {
    let text = String::from_utf8_lossy(bytes);
    for (line, content) in (1..).zip(text.lines()) {
        if used_action(content).is_some_and(|action| !pinned(action)) {
            let detail = "`uses:` line without a 40-character digest";
            findings.push(Finding::new(path, line, "uses: digest", detail));
        }
    }
}

fn used_action(line: &str) -> Option<&str> {
    let line = line.trim_start();
    let line = line.strip_prefix("- ").unwrap_or(line).trim_start();
    let value = line.strip_prefix("uses:")?.split(" #").next()?;
    Some(value.trim().trim_matches(['"', '\'']))
}

fn pinned(action: &str) -> bool {
    action.rsplit_once('@').is_some_and(|(_, digest)| {
        digest.len() == 40 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
}
