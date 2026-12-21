use std::cmp::Ordering;

use super::CrabinaryError;

struct Version<'a> {
    core: [u64; 3],
    len: usize,
    pre: Option<&'a str>,
    wildcard: bool,
}

impl<'a> Version<'a> {
    fn parse(text: &'a str) -> Option<Self> {
        let base = text.split_once('+').map_or(text, |(v, _)| v);
        let (base, pre) = base
            .split_once('-')
            .map_or((base, None), |(v, p)| (v, Some(p)));
        let mut version = Self {
            core: [0; 3],
            len: 0,
            pre,
            wildcard: false,
        };
        for (i, part) in base.split('.').enumerate() {
            if i >= 3 {
                return None;
            }
            if matches!(part, "*" | "x" | "X") {
                version.wildcard = true;
                continue;
            }
            if version.wildcard || (part.len() > 1 && part.starts_with('0')) {
                return None;
            }
            version.core[i] = part.parse().ok()?;
            version.len += 1;
        }
        if pre.is_some() && (version.len != 3 || pre == Some("")) {
            return None;
        }
        Some(version)
    }

    fn accepts(&self, op: &str, actual: &Self) -> bool {
        let prefix = actual.core[..self.len].cmp(&self.core[..self.len]);
        let order = prefix.then_with(|| prerelease_order(actual.pre, self.pre));
        match op {
            "=" => order.is_eq(),
            ">" => order.is_gt(),
            ">=" => order.is_ge(),
            "<" => order.is_lt(),
            "<=" => order.is_le(),
            "" if self.wildcard => order.is_eq(),
            _ => {
                let limit = if op == "~" {
                    self.len.min(2)
                } else {
                    self.core
                        .iter()
                        .position(|&part| part != 0)
                        .map_or(self.len, |i| (i + 1).min(self.len))
                };
                actual.core[..limit] == self.core[..limit] && order.is_ge()
            }
        }
    }
}

fn prerelease_order(left: Option<&str>, right: Option<&str>) -> Ordering {
    match (left, right) {
        (Some(a), Some(b)) => {
            for (x, y) in a.split('.').zip(b.split('.')) {
                let cmp = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(m), Ok(n)) => m.cmp(&n),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    _ => x.cmp(y),
                };
                if !cmp.is_eq() {
                    return cmp;
                }
            }
            a.len().cmp(&b.len())
        }
        _ => right.is_some().cmp(&left.is_some()),
    }
}

pub(super) fn matches(requirement: &str, version: &str) -> Result<bool, CrabinaryError> {
    let invalid = || CrabinaryError::InvalidInput {
        context: "dependency version",
        detail: format!("invalid requirement {requirement} or version {version}"),
    };
    let actual = Version::parse(version).ok_or_else(invalid)?;
    let mut permit_pre = actual.pre.is_none();
    for item in requirement.split(',').map(str::trim) {
        let op = [">=", "<=", "=", ">", "<", "~", "^"]
            .into_iter()
            .find(|prefix| item.starts_with(prefix))
            .unwrap_or("");
        let bound = Version::parse(item[op.len()..].trim()).ok_or_else(invalid)?;
        permit_pre |= bound.pre.is_some() && actual.core == bound.core;
        if !bound.accepts(op, &actual) {
            return Ok(false);
        }
    }
    Ok(permit_pre)
}
