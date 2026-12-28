//! Linux process identities. Process names in stat and status need not be UTF-8.

use std::collections::BTreeMap;
use std::io::{self, Read as _};
use std::path::Path;

use super::{Process, ProcessId, Scan, UserId};

pub(super) fn process_table(scan: Scan) -> io::Result<BTreeMap<ProcessId, Process>> {
    let entries = std::fs::read_dir("/proc")?;
    let mut table = BTreeMap::new();
    let mut bytes = Vec::with_capacity(4096);
    for entry in entries {
        let entry = entry?;
        let Some(pid) = parse_field(entry.file_name().as_encoded_bytes()) else {
            continue;
        };
        let dir = entry.path();
        let Some(mut process) = read_stat(&dir, &mut bytes) else {
            continue;
        };
        if matches!(scan, Scan::WithUsers) {
            process.user = read_user(&dir, &mut bytes);
        }
        table.insert(pid, process);
    }
    Ok(table)
}

fn read_into(path: &Path, bytes: &mut Vec<u8>) -> Option<()> {
    bytes.clear();
    std::fs::File::open(path).ok()?.read_to_end(bytes).ok()?;
    Some(())
}

pub(super) fn read_stat(dir: &Path, bytes: &mut Vec<u8>) -> Option<Process> {
    read_into(&dir.join("stat"), bytes)?;
    parse_stat(bytes)
}

fn live_stat_fields(bytes: &[u8]) -> Option<impl Iterator<Item = &[u8]>> {
    let close = bytes.iter().rposition(|byte| *byte == b')')?;
    let mut tokens = bytes[close + 1..]
        .split(u8::is_ascii_whitespace)
        .filter(|token| !token.is_empty());
    let state = tokens.next()?;
    if matches!(state, [b'Z' | b'X' | b'x']) {
        return None;
    }
    Some(tokens)
}

fn parse_stat(bytes: &[u8]) -> Option<Process> {
    let mut tokens = live_stat_fields(bytes)?;
    Some(Process {
        parent: parse_field(tokens.next()?)?,
        unit: parse_field(tokens.next()?)?,
        start: parse_field(tokens.nth(16)?)?,
        user: None,
    })
}

fn parse_field<T: std::str::FromStr>(token: &[u8]) -> Option<T> {
    std::str::from_utf8(token).ok()?.parse().ok()
}

pub(super) fn read_user(dir: &Path, bytes: &mut Vec<u8>) -> Option<UserId> {
    read_into(&dir.join("status"), bytes)?;
    parse_uid(bytes)
}

fn parse_uid(status: &[u8]) -> Option<UserId> {
    let line = status
        .split(|byte| *byte == b'\n')
        .find_map(|line| line.strip_prefix(b"Uid:"))?;
    let token = line
        .split(u8::is_ascii_whitespace)
        .find(|token| !token.is_empty())?;
    parse_field(token).map(UserId)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stat_parser_ignores_a_name_with_parens_and_non_utf8_bytes() {
        check_stat_parser();
    }

    fn check_stat_parser() {
        let stat = b"4242 (fake ) S 999 888 777 \xff name) S 111 222 333 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 4444 0 0\n";
        let parsed = parse_stat(stat).unwrap();
        assert_eq!(parsed.parent, 111);
        assert_eq!(parsed.unit, 222);
        assert_eq!(parsed.start, 4444);
        let mut dead = stat.to_vec();
        let close = dead.iter().rposition(|byte| *byte == b')').unwrap();
        for &dead_state in b"ZXx" {
            dead[close + 2] = dead_state;
            assert!(parse_stat(&dead).is_none());
        }
        assert!(parse_stat(b"4242 (fake) S 111 222").is_none());
    }

    #[test]
    fn uid_parser_reads_first_field_as_bytes() {
        check_uid_parser();
    }

    fn check_uid_parser() {
        let status = b"Name:\tfake\xff\nUid:\t1000\t0\t0\t0\nGid:\t1000\t1000\t1000\t1000\n";
        assert_eq!(parse_uid(status), Some(UserId(1000)));
        assert_eq!(parse_uid(b"Uid: 1234 999\n"), Some(UserId(1234)));
        assert_eq!(parse_uid(b"Uid:\tgarbage\n"), None);
        assert_eq!(parse_uid(b"Name:\tfake\nGid:\t1000\n"), None);
        assert_eq!(parse_uid(b""), None);
    }
}
