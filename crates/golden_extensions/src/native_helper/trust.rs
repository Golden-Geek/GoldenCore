use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{
    ContractResult, DiagnosticCode, HostPlatform, LocalId, PackageArtifact, PackageFile, PackageSelection,
    PermissionKind, PermissionScope, compatibility::issue,
};

/// Exact installed revision and payloads presented for separate local approval.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeHelperTrust {
    pub selection: PackageSelection,
    pub target: NativeHelperTarget,
}

/// Native payload and privilege identity stored in the user's local profile.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeHelperTarget {
    pub os: LocalId,
    pub arch: LocalId,
    pub variant: LocalId,
    pub executable: PackageFile,
    pub dependencies: Vec<PackageFile>,
    pub privileges: BTreeSet<PermissionScope>,
}

impl NativeHelperTrust {
    pub(crate) fn review(artifact: &PackageArtifact, platform: &HostPlatform) -> ContractResult<Self> {
        let manifest = artifact.manifest();
        let variant = manifest
            .variants
            .iter()
            .find(|candidate| candidate.matches_native(platform))
            .ok_or_else(|| {
                Box::new(issue(
                    manifest,
                    DiagnosticCode::Unsupported,
                    "/variants",
                    format!("no native helper for {}/{}", platform.os, platform.arch),
                ))
            })?;
        // PackageArtifact validates the file table, lengths and digests before review.
        let mut dependencies: Vec<_> = manifest
            .files
            .iter()
            .filter(|file| variant.dependencies.contains(&file.path))
            .cloned()
            .collect();
        dependencies.sort_unstable();
        let executable = manifest
            .files
            .iter()
            .find(|file| file.path == variant.path)
            .expect("validated native entry");
        Ok(Self {
            selection: PackageSelection::from(artifact),
            target: NativeHelperTarget {
                os: variant.os.clone(),
                arch: variant.arch.clone(),
                variant: variant.id.clone(),
                executable: executable.clone(),
                dependencies,
                privileges: manifest.permissions.iter().map(PermissionScope::from).collect(),
            },
        })
    }

    pub fn permission(&self) -> PermissionScope {
        PermissionScope {
            kind: PermissionKind::NativeHelper,
            scope: self.target.variant.clone(),
        }
    }
}

/// Verified bytes admitted under the profile's publication lock.
pub struct NativeHelperLaunch<'a> {
    pub(crate) target: &'a NativeHelperTarget,
    pub(crate) artifact: PackageArtifact,
}

impl NativeHelperLaunch<'_> {
    pub fn target(&self) -> &NativeHelperTarget {
        self.target
    }

    pub fn executable(&self) -> &[u8] {
        self.artifact
            .file(self.target.executable.path.as_str())
            .expect("verified native entry")
    }

    pub fn dependencies(&self) -> impl Iterator<Item = (&PackageFile, &[u8])> {
        self.target.dependencies.iter().map(|file| {
            let bytes = self
                .artifact
                .file(file.path.as_str())
                .expect("verified native dependency");
            (file, bytes)
        })
    }
}
