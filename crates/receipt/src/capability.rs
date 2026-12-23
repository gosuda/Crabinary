//! Capabilities, their owners and the used set.

use crate::canonical;
use crate::grant::Binding;
use serde::{Deserialize, Serialize};

/// The eight stages and the three tools. The domain is fixed (D38).
/// The variants are in the byte order of their names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Owner {
    /// Stage `assemble`.
    Assemble,
    /// Stage `body`.
    Body,
    /// Tool `doc`.
    Doc,
    /// Stage `execute`.
    Execute,
    /// Tool `format`.
    Format,
    /// Stage `generate`.
    Generate,
    /// Stage `instantiate`.
    Instantiate,
    /// Tool `lint`.
    Lint,
    /// Stage `resolve`.
    Resolve,
    /// Stage `syntax`.
    Syntax,
    /// Stage `typing`.
    Typing,
}

impl Owner {
    /// Every owner, in the byte order of the names.
    pub const ALL: [Owner; 11] = [
        Owner::Assemble,
        Owner::Body,
        Owner::Doc,
        Owner::Execute,
        Owner::Format,
        Owner::Generate,
        Owner::Instantiate,
        Owner::Lint,
        Owner::Resolve,
        Owner::Syntax,
        Owner::Typing,
    ];

    const NAMES: [&'static str; 11] = [
        "assemble",
        "body",
        "doc",
        "execute",
        "format",
        "generate",
        "instantiate",
        "lint",
        "resolve",
        "syntax",
        "typing",
    ];

    /// The name of the owner in a capability string.
    #[must_use]
    pub fn name(self) -> &'static str {
        Self::NAMES[self as usize]
    }
}

/// A string that is not `<owner>.<name>` with a known owner and a name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapabilityParseError;

impl std::fmt::Display for CapabilityParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("not a capability of a known owner")
    }
}

impl std::error::Error for CapabilityParseError {}

/// An owner and a name. It is ordered by the bytes of `<owner>.<name>`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Capability {
    owner: Owner,
    name: Box<str>,
}

impl Capability {
    /// Returns the capability, or an error for an empty name.
    ///
    /// # Errors
    ///
    /// The name is empty.
    pub fn new(owner: Owner, name: &str) -> Result<Capability, CapabilityParseError> {
        if name.is_empty() {
            return Err(CapabilityParseError);
        }
        Ok(Capability {
            owner,
            name: name.into(),
        })
    }

    /// The stage or tool that handles this capability.
    #[must_use]
    pub fn owner(&self) -> Owner {
        self.owner
    }

    /// The name after the first `.`.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl std::str::FromStr for Capability {
    type Err = CapabilityParseError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (owner, name) = text.split_once('.').ok_or(CapabilityParseError)?;
        let owner = Owner::ALL
            .into_iter()
            .find(|candidate| candidate.name() == owner)
            .ok_or(CapabilityParseError)?;
        Capability::new(owner, name)
    }
}

impl TryFrom<String> for Capability {
    type Error = CapabilityParseError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

impl From<Capability> for String {
    fn from(capability: Capability) -> String {
        format!("{}.{}", capability.owner.name(), capability.name)
    }
}

/// A `Uses` sequence that is not strictly increasing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsesParseError;

impl std::fmt::Display for UsesParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("used grants are not strictly increasing")
    }
}

impl std::error::Error for UsesParseError {}

fn binding_bytes(binding: &Binding) -> Vec<u8> {
    canonical::to_vec(binding).unwrap_or_else(|_| format!("{binding:?}").into_bytes())
}

fn cmp_used(left: &(Capability, Binding), right: &(Capability, Binding)) -> std::cmp::Ordering {
    left.0
        .cmp(&right.0)
        .then_with(|| binding_bytes(&left.1).cmp(&binding_bytes(&right.1)))
}

/// The grants a unit used, sorted and distinct.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    try_from = "Vec<(Capability, Binding)>",
    into = "Vec<(Capability, Binding)>"
)]
pub struct Uses(Vec<(Capability, Binding)>);

impl Uses {
    /// Returns the set of `used_grants`.
    #[must_use]
    pub fn new(mut used_grants: Vec<(Capability, Binding)>) -> Uses {
        used_grants.sort_unstable_by(cmp_used);
        used_grants.dedup();
        Uses(used_grants)
    }

    /// The used grants in order.
    #[must_use]
    pub fn as_slice(&self) -> &[(Capability, Binding)] {
        &self.0
    }
}

impl TryFrom<Vec<(Capability, Binding)>> for Uses {
    type Error = UsesParseError;

    fn try_from(used_grants: Vec<(Capability, Binding)>) -> Result<Uses, UsesParseError> {
        if used_grants
            .windows(2)
            .all(|pair| cmp_used(&pair[0], &pair[1]) == std::cmp::Ordering::Less)
        {
            Ok(Uses(used_grants))
        } else {
            Err(UsesParseError)
        }
    }
}

impl From<Uses> for Vec<(Capability, Binding)> {
    fn from(uses: Uses) -> Vec<(Capability, Binding)> {
        uses.0
    }
}

#[cfg(test)]
mod tests {
    use super::{Capability, Owner, Uses};
    use crate::canonical;
    use crate::digest::Digest;
    use crate::grant::Binding;
    use crate::keys::Pin;

    #[test]
    fn rejects_unknown_owners_and_empty_names() {
        check_rejects_unknown_owners_and_empty_names();
    }

    fn check_rejects_unknown_owners_and_empty_names() {
        for text in ["fmt.style", ".style", "lint.", "lint", ""] {
            assert!(text.parse::<Capability>().is_err(), "{text}");
        }
    }

    #[test]
    fn splits_at_the_first_dot_and_orders_by_bytes() {
        check_splits_at_the_first_dot_and_orders_by_bytes();
    }

    fn check_splits_at_the_first_dot_and_orders_by_bytes() {
        let dotted: Capability = "lint.a.b".parse().unwrap();
        assert_eq!((dotted.owner(), dotted.name()), (Owner::Lint, "a.b"));
        let mut names: Vec<&str> = Owner::ALL.iter().map(|owner| owner.name()).collect();
        let listed = names.clone();
        names.sort_unstable();
        assert_eq!(names, listed);
    }

    fn binding(name: &str) -> Binding {
        Binding::new(
            Pin::new(Digest::of(name.as_bytes())),
            Digest::of(name.as_bytes()),
            Digest::of(name.as_bytes()),
            name.to_owned(),
            1,
        )
    }

    fn used_grant(capability: &str, binding_name: &str) -> (Capability, Binding) {
        (capability.parse().unwrap(), binding(binding_name))
    }

    #[test]
    fn keeps_two_bindings_of_one_capability() {
        check_keeps_two_bindings_of_one_capability();
    }

    fn check_keeps_two_bindings_of_one_capability() {
        let capability: Capability = "lint.style".parse().unwrap();
        let uses = Uses::new(vec![
            (capability.clone(), binding("b")),
            (capability.clone(), binding("a")),
            (capability.clone(), binding("a")),
        ]);
        assert_eq!(uses.as_slice().len(), 2);
        assert_eq!(uses.as_slice()[0].0, capability);
        assert_eq!(uses.as_slice()[1].0, capability);
        assert_ne!(uses.as_slice()[0].1, uses.as_slice()[1].1);
        assert_ne!(uses.as_slice()[0], uses.as_slice()[1]);
    }

    fn used_grant_json(used: &(Capability, Binding)) -> String {
        let binding_bytes = canonical::to_vec(&used.1).unwrap();
        let binding_text = std::str::from_utf8(&binding_bytes).unwrap();
        format!(r#"["{}",{binding_text}]"#, String::from(used.0.clone()))
    }

    #[test]
    fn canonical_uses_must_be_strictly_increasing() {
        check_canonical_uses_must_be_strictly_increasing();
    }

    fn check_canonical_uses_must_be_strictly_increasing() {
        let mut sorted = vec![used_grant("lint.style", "b"), used_grant("lint.style", "a")];
        sorted.sort_unstable_by(super::cmp_used);
        let first = used_grant_json(&sorted[0]);
        let second = used_grant_json(&sorted[1]);

        let sorted_json = format!("[{first},{second}]");
        let uses: Uses = canonical::from_slice(sorted_json.as_bytes()).unwrap();
        assert_eq!(uses.as_slice(), sorted.as_slice());

        let swapped_json = format!("[{second},{first}]");
        assert!(canonical::from_slice::<Uses>(swapped_json.as_bytes()).is_err());

        let duplicate_json = format!("[{first},{first}]");
        assert!(canonical::from_slice::<Uses>(duplicate_json.as_bytes()).is_err());
    }
}
