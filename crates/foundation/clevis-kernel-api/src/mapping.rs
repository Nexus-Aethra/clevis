use std::fmt;
use std::str::FromStr;

/// Immutable logical v-kernel identifier.
///
/// Format follows design §2.4: starts with a lowercase ASCII letter followed
/// by 1..=48 characters from `[a-z0-9._-]`. IDs have no filesystem meaning
/// and are never used as directory names. `default` is reserved for the
/// legacy single-instance migration and therefore remains a valid id.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct VKernelId(String);

impl VKernelId {
    pub fn parse(value: &str) -> Result<Self, String> {
        let mut chars = value.chars();
        let Some(first) = chars.next() else {
            return Err("v-kernel id must not be empty".into());
        };
        if !first.is_ascii_lowercase() {
            return Err("v-kernel id must start with a lowercase ASCII letter".into());
        }
        let rest_len = value.len() - first.len_utf8();
        if !(1..=48).contains(&rest_len) {
            return Err("v-kernel id must contain 1..=48 characters after the first letter".into());
        }
        if !value.chars().skip(1).all(|ch| {
            ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '.' | '-' | '_')
        }) {
            return Err("v-kernel id contains unsupported characters".into());
        }
        Ok(Self(value.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for VKernelId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for VKernelId {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_vkernel_ids() {
        assert_eq!(VKernelId::parse("alpha").unwrap().as_str(), "alpha");
        assert_eq!(VKernelId::parse("default").unwrap().as_str(), "default");
        assert!(VKernelId::parse("a-1.b_2").is_ok());
        for bad in [
            "",
            "Alpha",
            "1alpha",
            "a",
            "a/b",
            "alpha beta",
            "alpha\0x",
            &format!("a{}", "b".repeat(49)),
        ] {
            assert!(VKernelId::parse(bad).is_err(), "accepted {bad:?}");
        }
    }
}
