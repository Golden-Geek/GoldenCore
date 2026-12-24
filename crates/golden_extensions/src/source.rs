use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};
use ts_rs::TS;
use url::Url;

use crate::InvalidIdentity;

/// A lookup instruction in a manifest. Trust and origin pins belong to the local profile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum PackageSource {
    Official {},
    Git { url: GitRepository },
}

impl Default for PackageSource {
    fn default() -> Self {
        Self::Official {}
    }
}

/// Canonical repository identity shared by manifests, manager requests and source pins.
/// Network destination and redirect checks still belong to the fetching client.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS)]
#[serde(try_from = "String", into = "String")]
#[ts(as = "String")]
pub struct GitRepository(String);

impl GitRepository {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn github(&self) -> Option<(&str, &str)> {
        self.0.strip_prefix("https://github.com/")?.split_once('/')
    }
}

impl FromStr for GitRepository {
    type Err = InvalidIdentity;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        let invalid = InvalidIdentity("expected an HTTPS Git repository URL without credentials, query or fragment");
        if input.len() > 2048 || input.bytes().any(|c| c.is_ascii_control() || c.is_ascii_whitespace()) {
            return Err(invalid);
        }
        // Check the original path before URL parsing can remove dot segments or repair separators.
        let (scheme, address) = input.split_once("://").ok_or(invalid)?;
        let (host, raw) = address.split_once('/').ok_or(invalid)?;
        if !scheme.eq_ignore_ascii_case("https") || host.is_empty() || host.contains(['@', '\\', '%', '?', '#']) {
            return Err(invalid);
        }
        let url = Url::parse(input).map_err(|_| invalid)?;
        let domain = url.domain().ok_or(invalid)?;
        let raw = raw.trim_end_matches('/');
        let github_path = (domain == "github.com").then(|| raw.to_ascii_lowercase());
        let raw = github_path.as_deref().unwrap_or(raw);
        let path = raw.strip_suffix(".git").unwrap_or(raw);
        if domain.ends_with('.')
            || path.ends_with(".git")
            || path.split('/').any(|part| {
                matches!(part, "" | "." | "..")
                    || !part
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_' | b'~'))
            })
        {
            return Err(invalid);
        }
        if domain == "github.com" {
            let (owner, name) = path.split_once('/').ok_or(invalid)?;
            if url.port().is_some()
                || owner.len() > 39
                || name.len() > 100
                || !owner.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
                || name.contains(['/', '~'])
            {
                return Err(invalid);
            }
            return Ok(Self(format!("https://github.com/{path}")));
        }
        // Other servers can have nested groups and case-sensitive repository names.
        Ok(Self(format!("{}/{path}", url.origin().ascii_serialization())))
    }
}

impl TryFrom<String> for GitRepository {
    type Error = InvalidIdentity;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<GitRepository> for String {
    fn from(repository: GitRepository) -> Self {
        repository.0
    }
}

impl fmt::Display for GitRepository {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(self.as_str())
    }
}
